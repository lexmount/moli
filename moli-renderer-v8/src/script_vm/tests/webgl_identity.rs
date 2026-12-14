//! WebGL identity coherence: every value a script can read comes from the
//! active `WebGlProfile`, and WebGL1/WebGL2 never disagree on shared values.

use super::*;
use moli_webapi::webgl::{WebGlProfile, WebGlValue};
use serde_json::{Value, json};

const ENCODE_JS: &str = r#"
const encode = value => ArrayBuffer.isView(value)
  ? { type: value.constructor.name, values: Array.from(value) }
  : value;
"#;

fn eval_json(vm: &mut StandaloneScriptVmHarness, body: &str) -> Value {
    let source = format!("(() => {{ {ENCODE_JS} {body} }})()");
    let result = vm
        .eval(&source)
        .expect("WebGL identity probe should evaluate");
    serde_json::from_str(&result).unwrap_or_else(|error| panic!("{error}: {result}"))
}

fn expected_value(value: WebGlValue) -> Value {
    match value {
        WebGlValue::Int(value) => json!(value),
        WebGlValue::Float(value) => json!(value),
        WebGlValue::Int32Array(values) => json!({ "type": "Int32Array", "values": values }),
        WebGlValue::Float32Array(values) => json!({ "type": "Float32Array", "values": values }),
        WebGlValue::Uint32Array(values) => json!({ "type": "Uint32Array", "values": values }),
    }
}

fn normalize_numbers(value: Value) -> Value {
    // JSON.stringify(2.0) is "2" while serde keeps 2.0; compare numerically.
    match value {
        Value::Number(number) => json!(number.as_f64().expect("finite number")),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize_numbers).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, normalize_numbers(value)))
                .collect(),
        ),
        other => other,
    }
}

#[test]
fn webgl1_and_webgl2_agree_on_every_shared_identity_value() {
    let profile = WebGlProfile::active();
    let pnames: Vec<u32> = profile
        .shared_parameters
        .iter()
        .map(|(pname, _)| *pname)
        .chain([0x1F00, 0x1F01, 0x9245, 0x9246])
        .collect();
    let mut vm = new_storage_test_vm("https://webgl-identity-shared.test/");
    let result = eval_json(
        &mut vm,
        &format!(
            r#"
  const pnames = {pnames:?};
  const read = kind => {{
    const gl = document.createElement('canvas').getContext(kind);
    gl.getExtension('WEBGL_debug_renderer_info');
    return pnames.map(pname => encode(gl.getParameter(pname)));
  }};
  return JSON.stringify({{ webgl: read('webgl'), webgl2: read('webgl2') }});
"#
        ),
    );
    let mut expected: Vec<Value> = profile
        .shared_parameters
        .iter()
        .map(|(_, value)| expected_value(*value))
        .collect();
    expected.extend([
        json!(profile.vendor),
        json!(profile.renderer),
        json!(profile.unmasked_vendor),
        json!(profile.unmasked_renderer),
    ]);
    let expected = normalize_numbers(Value::Array(expected));
    assert_eq!(normalize_numbers(result["webgl"].clone()), expected);
    assert_eq!(normalize_numbers(result["webgl2"].clone()), expected);
}

#[test]
fn default_profile_reports_chrome_windows_d3d11_identity() {
    let mut vm = new_storage_test_vm("https://webgl-identity-default.test/");
    let result = eval_json(
        &mut vm,
        r#"
  const gl = document.createElement('canvas').getContext('webgl');
  const gl2 = document.createElement('canvas').getContext('webgl2');
  const info = gl.getExtension('WEBGL_debug_renderer_info');
  const anisotropic = gl.getExtension('EXT_texture_filter_anisotropic');
  return JSON.stringify({
    strings: [gl.VENDOR, gl.RENDERER, gl.VERSION, gl.SHADING_LANGUAGE_VERSION].map(p => gl.getParameter(p)),
    strings2: [gl2.VERSION, gl2.SHADING_LANGUAGE_VERSION].map(p => gl2.getParameter(p)),
    unmasked: [gl.getParameter(info.UNMASKED_VENDOR_WEBGL), gl.getParameter(info.UNMASKED_RENDERER_WEBGL)],
    limits: [gl.MAX_TEXTURE_SIZE, gl.MAX_VERTEX_UNIFORM_VECTORS, gl.MAX_VARYING_VECTORS].map(p => gl.getParameter(p)),
    viewport: encode(gl.getParameter(gl.MAX_VIEWPORT_DIMS)),
    pointSize: encode(gl.getParameter(gl.ALIASED_POINT_SIZE_RANGE)),
    lineWidth: encode(gl.getParameter(gl.ALIASED_LINE_WIDTH_RANGE)),
    anisotropy: gl.getParameter(anisotropic.MAX_TEXTURE_MAX_ANISOTROPY_EXT),
    webgl2: [gl2.MAX_3D_TEXTURE_SIZE, gl2.MAX_DRAW_BUFFERS, gl2.MAX_ELEMENT_INDEX, gl2.MAX_UNIFORM_BLOCK_SIZE].map(p => gl2.getParameter(p)),
    extensionCounts: [gl.getSupportedExtensions().length, gl2.getSupportedExtensions().length],
  });
"#,
    );
    assert_eq!(
        result,
        json!({
            "strings": ["WebKit", "WebKit WebGL", "WebGL 1.0 (OpenGL ES 2.0 Chromium)", "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)"],
            "strings2": ["WebGL 2.0 (OpenGL ES 3.0 Chromium)", "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)"],
            "unmasked": ["Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Ti SUPER (0x00002705) Direct3D11 vs_5_0 ps_5_0, D3D11)"],
            "limits": [16384, 4095, 30],
            "viewport": {"type": "Int32Array", "values": [32767, 32767]},
            "pointSize": {"type": "Float32Array", "values": [1, 1024]},
            "lineWidth": {"type": "Float32Array", "values": [1, 1]},
            "anisotropy": 16,
            "webgl2": [2048, 8, 4294967294u64, 65536],
            "extensionCounts": [35, 32],
        })
    );
}

#[test]
fn every_supported_extension_returns_a_cached_object_and_unlisted_names_return_null() {
    let mut vm = new_storage_test_vm("https://webgl-identity-extensions.test/");
    let result = eval_json(
        &mut vm,
        r#"
  const check = kind => {
    const gl = document.createElement('canvas').getContext(kind);
    const names = gl.getSupportedExtensions();
    const missing = names.filter(name => gl.getExtension(name) === null);
    const unstable = names.filter(name => gl.getExtension(name) !== gl.getExtension(name));
    const anisotropic = gl.getExtension('EXT_texture_filter_anisotropic');
    return {
      count: names.length,
      missing,
      unstable,
      unlisted: [
        gl.getExtension('MOLI_not_an_extension'),
        gl.getExtension('ext_texture_filter_anisotropic'),
        gl.getExtension(kind === 'webgl' ? 'EXT_color_buffer_float' : 'OES_vertex_array_object'),
      ],
      anisotropic: [
        Object.prototype.toString.call(anisotropic),
        anisotropic.TEXTURE_MAX_ANISOTROPY_EXT,
        anisotropic.MAX_TEXTURE_MAX_ANISOTROPY_EXT,
        Object.getOwnPropertyNames(anisotropic).length,
      ],
    };
  };
  const gl = document.createElement('canvas').getContext('webgl');
  const vao = gl.getExtension('OES_vertex_array_object');
  const instanced = gl.getExtension('ANGLE_instanced_arrays');
  return JSON.stringify({
    webgl: check('webgl'),
    webgl2: check('webgl2'),
    methods: [
      Object.prototype.toString.call(vao.createVertexArrayOES()),
      vao.isVertexArrayOES(null),
      instanced.vertexAttribDivisorANGLE(0, 1),
      instanced.vertexAttribDivisorANGLE.length,
      'prototype' in instanced.vertexAttribDivisorANGLE,
    ],
  });
"#,
    );
    let anisotropic = json!(["[object EXTTextureFilterAnisotropic]", 34046, 34047, 0]);
    assert_eq!(
        result,
        json!({
            "webgl": {"count": 35, "missing": [], "unstable": [], "unlisted": [null, null, null], "anisotropic": anisotropic},
            "webgl2": {"count": 32, "missing": [], "unstable": [], "unlisted": [null, null, null], "anisotropic": anisotropic},
            "methods": ["[object WebGLVertexArrayObject]", false, null, 2, false],
        })
    );
}

#[test]
fn gated_and_unknown_parameters_return_null_and_record_invalid_enum() {
    let mut vm = new_storage_test_vm("https://webgl-identity-gated.test/");
    let result = eval_json(
        &mut vm,
        r#"
  const gl = document.createElement('canvas').getContext('webgl');
  const probe = pname => [gl.getParameter(pname), gl.getError(), gl.getError()];
  const before = [probe(0x9245), probe(0x9246), probe(0x84FF), probe(0x8824)];
  gl.getExtension('WEBGL_debug_renderer_info');
  gl.getExtension('WEBGL_draw_buffers');
  return JSON.stringify({
    before,
    unknown: probe(0x1234),
    webgl2Only: probe(0x8073),
    afterEnable: [probe(0x9245)[0] !== null, probe(0x8824)],
  });
"#,
    );
    let invalid = json!([null, 1280, 0]);
    assert_eq!(
        result,
        json!({
            "before": [invalid, invalid, invalid, invalid],
            "unknown": invalid,
            "webgl2Only": invalid,
            "afterEnable": [true, [8, 0, 0]],
        })
    );
}

#[test]
fn experimental_webgl_aliases_webgl_and_context_kinds_stay_locked() {
    let mut vm = new_storage_test_vm("https://webgl-identity-context-ids.test/");
    let result = eval_json(
        &mut vm,
        r#"
  const canvas = document.createElement('canvas');
  const legacy = canvas.getContext('experimental-webgl');
  const other = document.createElement('canvas');
  const gl2 = other.getContext('webgl2');
  return JSON.stringify([
    Object.prototype.toString.call(legacy),
    canvas.getContext('webgl') === legacy,
    canvas.getContext('experimental-webgl') === legacy,
    canvas.getContext('webgl2'),
    canvas.getContext('2d'),
    document.createElement('canvas').getContext('experimental-webgl2'),
    other.getContext('webgl2') === gl2,
    other.getContext('webgl'),
    legacy.canvas === canvas,
  ]);
"#,
    );
    assert_eq!(
        result,
        json!([
            "[object WebGLRenderingContext]",
            true,
            true,
            null,
            null,
            null,
            true,
            null,
            true
        ])
    );
}

#[test]
fn drawing_buffer_follows_canvas_size_and_reports_color_space() {
    let mut vm = new_storage_test_vm("https://webgl-identity-drawing-buffer.test/");
    let result = eval_json(
        &mut vm,
        r#"
  const canvas = document.createElement('canvas');
  const gl = canvas.getContext('webgl');
  const initial = [gl.drawingBufferWidth, gl.drawingBufferHeight];
  canvas.width = 64;
  canvas.height = 40000;
  const resized = [gl.drawingBufferWidth, gl.drawingBufferHeight];
  const offscreen = new OffscreenCanvas(32, 18).getContext('webgl2');
  return JSON.stringify({
    initial,
    resized,
    offscreen: [offscreen.drawingBufferWidth, offscreen.drawingBufferHeight],
    colorSpace: [gl.drawingBufferColorSpace, gl.unpackColorSpace, offscreen.drawingBufferColorSpace],
    accessor: typeof Object.getOwnPropertyDescriptor(WebGLRenderingContext.prototype, 'drawingBufferWidth').get,
  });
"#,
    );
    assert_eq!(
        result,
        json!({
            "initial": [300, 150],
            "resized": [64, 32767],
            "offscreen": [32, 18],
            "colorSpace": ["srgb", "srgb", "srgb"],
            "accessor": "function",
        })
    );
}

#[test]
fn shader_precision_and_context_attributes_match_chrome() {
    let mut vm = new_storage_test_vm("https://webgl-identity-precision.test/");
    let result = eval_json(
        &mut vm,
        r#"
  const gl = document.createElement('canvas').getContext('webgl');
  const format = (shader, precision) => {
    const value = gl.getShaderPrecisionFormat(shader, precision);
    return value && [value.rangeMin, value.rangeMax, value.precision];
  };
  return JSON.stringify({
    highFloat: format(gl.FRAGMENT_SHADER, gl.HIGH_FLOAT),
    lowInt: format(gl.VERTEX_SHADER, gl.LOW_INT),
    invalid: [format(0, gl.HIGH_FLOAT), gl.getError(), format(gl.VERTEX_SHADER, 0), gl.getError()],
    attributes: JSON.stringify(gl.getContextAttributes()),
  });
"#,
    );
    assert_eq!(
        result,
        json!({
            "highFloat": [127, 127, 23],
            "lowInt": [31, 30, 0],
            "invalid": [null, 1280, null, 1280],
            // Captured verbatim from headless Chrome 158.
            "attributes": r#"{"alpha":true,"antialias":true,"depth":true,"desynchronized":false,"failIfMajorPerformanceCaveat":false,"powerPreference":"default","premultipliedAlpha":true,"preserveDrawingBuffer":false,"stencil":false,"xrCompatible":false}"#,
        })
    );
}
