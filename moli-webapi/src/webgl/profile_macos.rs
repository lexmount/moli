//! Chrome 158 headless on macOS, ANGLE Metal on Apple silicon. Every value is
//! `[cap-mac]` unless marked otherwise; the default renderer string is not
//! (see `MACOS_METAL_RENDERERS`).

use super::{
    ANGLE_FLOAT_PRECISION, ANGLE_INT_PRECISION, CHROMIUM_CONTEXT_ATTRIBUTES, MAX_COLOR_ATTACHMENTS,
    MAX_DRAW_BUFFERS, MAX_VIEWPORT_DIMS, WebGlProfile, WebGlRendererChoice, WebGlValue,
    concat_parameters,
};
use WebGlValue::{Float, Float32Array, Int, Int32Array, Uint32Array};
use std::borrow::Cow;

const MACOS_METAL_SHARED: [(u32, WebGlValue); 25] = concat_parameters(
    chromium_default_framebuffer_parameters!(),
    [
        (0x0D33, Int(16384)),
        (0x84E8, Int(16384)),
        (0x851C, Int(16384)),
        (MAX_VIEWPORT_DIMS, Int32Array(&[16384, 16384])),
        (0x8869, Int(16)),
        (0x8DFB, Int(1024)),
        (0x8DFC, Int(30)),
        (0x8DFD, Int(1024)),
        (0x8872, Int(16)),
        (0x8B4C, Int(16)),
        (0x8B4D, Int(32)),
        (0x846E, Float32Array(&[1.0, 1.0])),
        (0x846D, Float32Array(&[1.0, 511.0])),
        (0x0D50, Int(4)),
    ],
);

const MACOS_METAL_WEBGL2: &[(u32, WebGlValue)] = &[
    (0x8073, Int(2048)),
    (0x88FF, Int(2048)),
    (MAX_COLOR_ATTACHMENTS, Int(8)),
    (MAX_DRAW_BUFFERS, Int(8)),
    (0x8D57, Int(8)),
    (0x80E8, Int(2147483647)),
    (0x80E9, Int(2147483647)),
    (0x8D6B, Int(4294967294)),
    (0x84FD, Float(15.0)),
    (0x8B4A, Int(4096)),
    (0x8B49, Int(4096)),
    (0x8B4B, Int(120)),
    (0x9122, Int(120)),
    (0x9125, Int(120)),
    (0x8A2B, Int(16)),
    (0x8A2D, Int(16)),
    (0x8A2E, Int(32)),
    (0x8A2F, Int(32)),
    (0x8A30, Int(16384)),
    (0x8A34, Int(16)),
    (0x8A31, Int(69632)),
    (0x8A33, Int(69632)),
    (0x8C8A, Int(128)),
    (0x8C8B, Int(4)),
    (0x8C80, Int(4)),
    (0x8904, Int(-8)),
    (0x8905, Int(7)),
    (0x9111, Int(0)),
    (0x9247, Int(0)),
];

const MACOS_METAL_WEBGL1_EXTENSIONS: &[&str] = &[
    "ANGLE_instanced_arrays",
    "EXT_blend_minmax",
    "EXT_clip_control",
    "EXT_color_buffer_half_float",
    "EXT_depth_clamp",
    "EXT_disjoint_timer_query",
    "EXT_float_blend",
    "EXT_frag_depth",
    "EXT_polygon_offset_clamp",
    "EXT_shader_texture_lod",
    "EXT_texture_compression_bptc",
    "EXT_texture_compression_rgtc",
    "EXT_texture_filter_anisotropic",
    "EXT_texture_mirror_clamp_to_edge",
    "EXT_sRGB",
    "KHR_parallel_shader_compile",
    "OES_element_index_uint",
    "OES_fbo_render_mipmap",
    "OES_standard_derivatives",
    "OES_texture_float",
    "OES_texture_float_linear",
    "OES_texture_half_float",
    "OES_texture_half_float_linear",
    "OES_vertex_array_object",
    "WEBGL_blend_func_extended",
    "WEBGL_color_buffer_float",
    "WEBGL_compressed_texture_astc",
    "WEBGL_compressed_texture_etc",
    "WEBGL_compressed_texture_etc1",
    "WEBGL_compressed_texture_pvrtc",
    "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb",
    "WEBGL_debug_renderer_info",
    "WEBGL_debug_shaders",
    "WEBGL_depth_texture",
    "WEBGL_draw_buffers",
    "WEBGL_lose_context",
    "WEBGL_multi_draw",
    "WEBGL_polygon_mode",
];

const MACOS_METAL_WEBGL2_EXTENSIONS: &[&str] = &[
    "EXT_clip_control",
    "EXT_color_buffer_float",
    "EXT_color_buffer_half_float",
    "EXT_conservative_depth",
    "EXT_depth_clamp",
    "EXT_disjoint_timer_query_webgl2",
    "EXT_float_blend",
    "EXT_polygon_offset_clamp",
    "EXT_render_snorm",
    "EXT_texture_compression_bptc",
    "EXT_texture_compression_rgtc",
    "EXT_texture_filter_anisotropic",
    "EXT_texture_mirror_clamp_to_edge",
    "EXT_texture_norm16",
    "KHR_parallel_shader_compile",
    "NV_shader_noperspective_interpolation",
    "OES_draw_buffers_indexed",
    "OES_sample_variables",
    "OES_shader_multisample_interpolation",
    "OES_texture_float_linear",
    "WEBGL_blend_func_extended",
    "WEBGL_clip_cull_distance",
    "WEBGL_compressed_texture_astc",
    "WEBGL_compressed_texture_etc",
    "WEBGL_compressed_texture_etc1",
    "WEBGL_compressed_texture_pvrtc",
    "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb",
    "WEBGL_debug_renderer_info",
    "WEBGL_debug_shaders",
    "WEBGL_lose_context",
    "WEBGL_multi_draw",
    "WEBGL_polygon_mode",
    "WEBGL_provoking_vertex",
    "WEBGL_render_shared_exponent",
    "WEBGL_shader_pixel_local_storage",
    "WEBGL_stencil_texturing",
];

/// Real Apple-silicon renderer strings selectable with `--webgl-renderer <key>`.
///
/// Every string was seen in the wild with the exact ANGLE Metal shape of the
/// `[cap-mac]` capture. Source for M1..M4 / Pro: the checkproxy.org GPU library
/// (crowd-sourced WebGL scans, pages `gpu-list/detail/angle-apple-angle-metal-
/// renderer-apple-<chip>-unspecified-version`, read 2026-12-15), which reports
/// vendor `Google Inc. (Apple)` and MAX_TEXTURE_SIZE 16384 for each, as here.
///
/// The parameter and extension tables are still the single M5 Max capture:
/// no capture exists for the other chips, so per-chip differences (if ANGLE
/// derives any from the Metal GPU family) are not modelled. Only the
/// renderer string varies; vendor and tables stay one coherent Apple set.
const MACOS_METAL_RENDERERS: &[WebGlRendererChoice] = &[
    WebGlRendererChoice {
        key: "apple-m1",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m2",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m3",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M3, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m4",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M4, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m1-pro",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M1 Pro, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m2-pro",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M2 Pro, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m3-pro",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M3 Pro, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m4-pro",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M4 Pro, Unspecified Version)",
        source: "checkproxy.org GPU library",
    },
    WebGlRendererChoice {
        key: "apple-m5-max",
        unmasked_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M5 Max, Unspecified Version)",
        source: "[cap-mac], the capture the tables come from",
    },
];

/// The default chip: the M1 base chip has the largest installed base of the
/// Apple-silicon Macs, so it is the least distinctive string in the table.
pub const CHROME_MACOS_METAL_DEFAULT_RENDERER: &str = "apple-m1";

pub const CHROME_MACOS_METAL: WebGlProfile = WebGlProfile {
    name: "chrome-macos-metal",
    vendor: "WebKit",
    renderer: "WebKit WebGL",
    webgl1_version: "WebGL 1.0 (OpenGL ES 2.0 Chromium)",
    webgl1_shading_language_version: "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)",
    webgl2_version: "WebGL 2.0 (OpenGL ES 3.0 Chromium)",
    webgl2_shading_language_version: "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)",
    unmasked_vendor: Cow::Borrowed("Google Inc. (Apple)"),
    // Must equal MACOS_METAL_RENDERERS[CHROME_MACOS_METAL_DEFAULT_RENDERER] (tested).
    unmasked_renderer: Cow::Borrowed(
        "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)",
    ),
    shared_parameters: &MACOS_METAL_SHARED,
    webgl2_parameters: MACOS_METAL_WEBGL2,
    max_anisotropy: 16.0,
    webgl1_extensions: MACOS_METAL_WEBGL1_EXTENSIONS,
    webgl2_extensions: MACOS_METAL_WEBGL2_EXTENSIONS,
    float_precision: ANGLE_FLOAT_PRECISION,
    int_precision: ANGLE_INT_PRECISION,
    context_attributes: CHROMIUM_CONTEXT_ATTRIBUTES,
    renderer_choices: MACOS_METAL_RENDERERS,
};
