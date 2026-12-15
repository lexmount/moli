//! The single source of every WebGL identity value (strings, numeric limits,
//! extension lists, shader precision, context attributes) for both WebGL1 and
//! WebGL2. Drawing is still a no-raster stub; this only keeps what scripts can
//! *read* coherent with one real Chrome/ANGLE configuration.
//!
//! Provenance key used in the comments below:
//! - `[cap-mac]`  captured from headless Chrome 158 on macOS (ANGLE Metal, Apple M5 Max), 2026-12-15.
//!   The default macOS renderer *string* is a base M1 instead (see `profile_macos.rs`).
//! - `[pub-win]`  a public Windows Chrome fingerprint dump (ANGLE D3D11, NVIDIA RTX 4070 Ti SUPER).
//! - `[pub-win2]` a public Windows 11 Chromium `getSupportedExtensions()` dump for WebGL2 on ANGLE D3D11.
//! - `[angle]`    derived from ANGLE `renderer11_utils.cpp` feature-level 11 caps and D3D11 limits.
//! - `[unsourced]` not observed on Windows; copied from `[cap-mac]` or the GL default and may differ.

use std::borrow::Cow;
use std::sync::OnceLock;

/// A `getParameter` result with the JS type Chrome uses for that pname.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WebGlValue {
    /// GLint / GLint64 / GLuint; returned as a JS number.
    Int(i64),
    /// GLfloat; returned as a JS number.
    Float(f64),
    Int32Array(&'static [i32]),
    Float32Array(&'static [f32]),
    Uint32Array(&'static [u32]),
}

/// `{rangeMin, rangeMax, precision}` as returned by `getShaderPrecisionFormat`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WebGlPrecision {
    pub range_min: i32,
    pub range_max: i32,
    pub precision: i32,
}

/// Defaults reported by `getContextAttributes()` (requested attributes are not yet honoured).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WebGlContextAttributeDefaults {
    pub alpha: bool,
    pub antialias: bool,
    pub depth: bool,
    pub desynchronized: bool,
    pub fail_if_major_performance_caveat: bool,
    pub power_preference: &'static str,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    pub stencil: bool,
    pub xr_compatible: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebGlProfile {
    pub name: &'static str,
    /// `VENDOR` / `RENDERER`: Chromium masks these to fixed strings on every platform.
    pub vendor: &'static str,
    pub renderer: &'static str,
    pub webgl1_version: &'static str,
    pub webgl1_shading_language_version: &'static str,
    pub webgl2_version: &'static str,
    pub webgl2_shading_language_version: &'static str,
    /// `WEBGL_debug_renderer_info` values; owned so launch flags can override them.
    pub unmasked_vendor: Cow<'static, str>,
    pub unmasked_renderer: Cow<'static, str>,
    /// Limits shared by WebGL1 and WebGL2 contexts (one entry per pname).
    pub shared_parameters: &'static [(u32, WebGlValue)],
    /// Pnames that only WebGL2 accepts. `MAX_DRAW_BUFFERS`/`MAX_COLOR_ATTACHMENTS`
    /// also answer WebGL1 once `WEBGL_draw_buffers` is enabled.
    pub webgl2_parameters: &'static [(u32, WebGlValue)],
    /// `MAX_TEXTURE_MAX_ANISOTROPY_EXT`, gated on `EXT_texture_filter_anisotropic`.
    pub max_anisotropy: f64,
    pub webgl1_extensions: &'static [&'static str],
    pub webgl2_extensions: &'static [&'static str],
    pub float_precision: WebGlPrecision,
    pub int_precision: WebGlPrecision,
    pub context_attributes: WebGlContextAttributeDefaults,
    /// Real `UNMASKED_RENDERER_WEBGL` strings that `--webgl-renderer <key>` may
    /// select without contradicting this profile's vendor and tables. Empty
    /// when no alternative is known to share them.
    pub renderer_choices: &'static [WebGlRendererChoice],
}

/// One selectable renderer string, with where it was observed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WebGlRendererChoice {
    pub key: &'static str,
    pub unmasked_renderer: &'static str,
    pub source: &'static str,
}

pub const UNMASKED_VENDOR_WEBGL: u32 = 0x9245;
pub const UNMASKED_RENDERER_WEBGL: u32 = 0x9246;
pub const MAX_TEXTURE_MAX_ANISOTROPY_EXT: u32 = 0x84FF;
pub const MAX_DRAW_BUFFERS: u32 = 0x8824;
pub const MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
pub const MAX_VIEWPORT_DIMS: u32 = 0x0D3A;

const CHROMIUM_CONTEXT_ATTRIBUTES: WebGlContextAttributeDefaults = WebGlContextAttributeDefaults {
    alpha: true,
    antialias: true,
    depth: true,
    desynchronized: false,
    fail_if_major_performance_caveat: false,
    power_preference: "default",
    premultiplied_alpha: true,
    preserve_drawing_buffer: false,
    stencil: false,
    xr_compatible: false,
};

/// `[pub-win]` highp/mediump/lowp floats are IEEE single; ints report 0 bits of precision.
const ANGLE_FLOAT_PRECISION: WebGlPrecision = WebGlPrecision {
    range_min: 127,
    range_max: 127,
    precision: 23,
};
const ANGLE_INT_PRECISION: WebGlPrecision = WebGlPrecision {
    range_min: 31,
    range_max: 30,
    precision: 0,
};

use WebGlValue::{Float, Float32Array, Int, Int32Array, Uint32Array};

/// Values that follow from Chromium's default drawing buffer and stay the same
/// across GPUs: RGBA8 + 24-bit depth, no stencil, 4x MSAA. `[cap-mac]`
macro_rules! chromium_default_framebuffer_parameters {
    () => {
        [
            (0x0D52, Int(8)),          // RED_BITS
            (0x0D53, Int(8)),          // GREEN_BITS
            (0x0D54, Int(8)),          // BLUE_BITS
            (0x0D55, Int(8)),          // ALPHA_BITS
            (0x0D56, Int(24)),         // DEPTH_BITS
            (0x0D57, Int(0)),          // STENCIL_BITS
            (0x80A8, Int(1)),          // SAMPLE_BUFFERS ([unsourced] on Windows)
            (0x80A9, Int(4)),          // SAMPLES ([unsourced] on Windows)
            (0x8B9B, Int(0x1908)),     // IMPLEMENTATION_COLOR_READ_FORMAT = RGBA
            (0x8B9A, Int(0x1401)),     // IMPLEMENTATION_COLOR_READ_TYPE = UNSIGNED_BYTE
            (0x86A3, Uint32Array(&[])), // COMPRESSED_TEXTURE_FORMATS: none until a compression extension is enabled
        ]
    };
}

const WINDOWS_D3D11_SHARED: [(u32, WebGlValue); 25] = {
    let framebuffer = chromium_default_framebuffer_parameters!();
    let limits = [
        (0x0D33, Int(16384)),                             // MAX_TEXTURE_SIZE [pub-win]
        (0x84E8, Int(16384)),                             // MAX_RENDERBUFFER_SIZE [pub-win]
        (0x851C, Int(16384)),                             // MAX_CUBE_MAP_TEXTURE_SIZE [pub-win]
        (MAX_VIEWPORT_DIMS, Int32Array(&[32767, 32767])), // [pub-win]
        (0x8869, Int(16)),                                // MAX_VERTEX_ATTRIBS [pub-win]
        (0x8DFB, Int(4095)),                              // MAX_VERTEX_UNIFORM_VECTORS [pub-win]
        (0x8DFC, Int(30)),                                // MAX_VARYING_VECTORS [pub-win]
        (0x8DFD, Int(1024)),                              // MAX_FRAGMENT_UNIFORM_VECTORS [pub-win]
        (0x8872, Int(16)),                                // MAX_TEXTURE_IMAGE_UNITS [pub-win]
        (0x8B4C, Int(16)), // MAX_VERTEX_TEXTURE_IMAGE_UNITS [pub-win]
        (0x8B4D, Int(32)), // MAX_COMBINED_TEXTURE_IMAGE_UNITS [pub-win]
        (0x846E, Float32Array(&[1.0, 1.0])), // ALIASED_LINE_WIDTH_RANGE [pub-win]
        (0x846D, Float32Array(&[1.0, 1024.0])), // ALIASED_POINT_SIZE_RANGE [pub-win]
        (0x0D50, Int(4)),  // SUBPIXEL_BITS [unsourced]
    ];
    concat_parameters(framebuffer, limits)
};

/// `[angle]` D3D11 feature level 11: 14 constant buffers minus 2 reserved per
/// stage, 32 output registers minus 2 reserved, 4096-vector constant buffers.
const WINDOWS_D3D11_WEBGL2: &[(u32, WebGlValue)] = &[
    (0x8073, Int(2048)), // MAX_3D_TEXTURE_SIZE
    (0x88FF, Int(2048)), // MAX_ARRAY_TEXTURE_LAYERS
    (MAX_COLOR_ATTACHMENTS, Int(8)),
    (MAX_DRAW_BUFFERS, Int(8)),
    (0x8D57, Int(8)),          // MAX_SAMPLES [unsourced]: GPU/format dependent
    (0x80E8, Int(2147483647)), // MAX_ELEMENTS_VERTICES
    (0x80E9, Int(2147483647)), // MAX_ELEMENTS_INDICES
    (0x8D6B, Int(4294967294)), // MAX_ELEMENT_INDEX
    (0x84FD, Float(2.0)),      // MAX_TEXTURE_LOD_BIAS
    (0x8B4A, Int(16380)),      // MAX_VERTEX_UNIFORM_COMPONENTS = 4095 * 4
    (0x8B49, Int(4096)),       // MAX_FRAGMENT_UNIFORM_COMPONENTS = 1024 * 4
    (0x8B4B, Int(120)),        // MAX_VARYING_COMPONENTS
    (0x9122, Int(120)),        // MAX_VERTEX_OUTPUT_COMPONENTS
    (0x9125, Int(120)),        // MAX_FRAGMENT_INPUT_COMPONENTS
    (0x8A2B, Int(12)),         // MAX_VERTEX_UNIFORM_BLOCKS
    (0x8A2D, Int(12)),         // MAX_FRAGMENT_UNIFORM_BLOCKS
    (0x8A2E, Int(24)),         // MAX_COMBINED_UNIFORM_BLOCKS
    (0x8A2F, Int(24)),         // MAX_UNIFORM_BUFFER_BINDINGS
    (0x8A30, Int(65536)),      // MAX_UNIFORM_BLOCK_SIZE
    (0x8A34, Int(256)),        // UNIFORM_BUFFER_OFFSET_ALIGNMENT
    (0x8A31, Int(212988)),     // MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS = 12 * 16384 + 16380
    (0x8A33, Int(200704)),     // MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS = 12 * 16384 + 4096
    (0x8C8A, Int(120)),        // MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS
    (0x8C8B, Int(4)),          // MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS
    (0x8C80, Int(30)),         // MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS = 120 / 4
    (0x8904, Int(-8)),         // MIN_PROGRAM_TEXEL_OFFSET
    (0x8905, Int(7)),          // MAX_PROGRAM_TEXEL_OFFSET
    (0x9111, Int(0)),          // MAX_SERVER_WAIT_TIMEOUT (WebGL reports 0) [cap-mac]
    (0x9247, Int(0)),          // MAX_CLIENT_WAIT_TIMEOUT_WEBGL [cap-mac]
];

/// `[pub-win]` (35 names, Chrome on ANGLE D3D11).
const WINDOWS_D3D11_WEBGL1_EXTENSIONS: &[&str] = &[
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

/// `[pub-win2]` (32 names, Chromium on ANGLE D3D11).
const WINDOWS_D3D11_WEBGL2_EXTENSIONS: &[&str] = &[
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
    "OVR_multiview2",
    "WEBGL_blend_func_extended",
    "WEBGL_clip_cull_distance",
    "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb",
    "WEBGL_debug_renderer_info",
    "WEBGL_debug_shaders",
    "WEBGL_lose_context",
    "WEBGL_multi_draw",
    "WEBGL_polygon_mode",
    "WEBGL_provoking_vertex",
    "WEBGL_stencil_texturing",
];

/// Default: Chrome on Windows 10/11 x64 with ANGLE's D3D11 backend, matching
/// the Windows Chrome identity Moli's default user agent claims.
pub const CHROME_WINDOWS_D3D11: WebGlProfile = WebGlProfile {
    name: "chrome-windows-d3d11",
    vendor: "WebKit",
    renderer: "WebKit WebGL",
    webgl1_version: "WebGL 1.0 (OpenGL ES 2.0 Chromium)",
    webgl1_shading_language_version: "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)",
    webgl2_version: "WebGL 2.0 (OpenGL ES 3.0 Chromium)",
    webgl2_shading_language_version: "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)",
    unmasked_vendor: Cow::Borrowed("Google Inc. (NVIDIA)"),
    // [pub-win] verbatim.
    unmasked_renderer: Cow::Borrowed(
        "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Ti SUPER (0x00002705) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    ),
    shared_parameters: &WINDOWS_D3D11_SHARED,
    webgl2_parameters: WINDOWS_D3D11_WEBGL2,
    max_anisotropy: 16.0, // D3D11_REQ_MAXANISOTROPY
    webgl1_extensions: WINDOWS_D3D11_WEBGL1_EXTENSIONS,
    webgl2_extensions: WINDOWS_D3D11_WEBGL2_EXTENSIONS,
    float_precision: ANGLE_FLOAT_PRECISION,
    int_precision: ANGLE_INT_PRECISION,
    context_attributes: CHROMIUM_CONTEXT_ATTRIBUTES,
    // Only one D3D11 capture exists; another GPU would need its own tables.
    renderer_choices: &[],
};

const fn concat_parameters<const A: usize, const B: usize, const N: usize>(
    a: [(u32, WebGlValue); A],
    b: [(u32, WebGlValue); B],
) -> [(u32, WebGlValue); N] {
    assert!(A + B == N, "parameter table length mismatch");
    let mut out = [(0, Int(0)); N];
    let mut index = 0;
    while index < A {
        out[index] = a[index];
        index += 1;
    }
    while index < N {
        out[index] = b[index - A];
        index += 1;
    }
    out
}

#[path = "profile_macos.rs"]
mod macos;
pub use macos::{CHROME_MACOS_METAL, CHROME_MACOS_METAL_DEFAULT_RENDERER};

/// Built-in profiles selectable by name (`--webgl-profile`).
pub const BUILTIN_PROFILES: &[&WebGlProfile] = &[&CHROME_WINDOWS_D3D11, &CHROME_MACOS_METAL];

static ACTIVE_PROFILE: OnceLock<WebGlProfile> = OnceLock::new();

impl WebGlProfile {
    pub fn builtin(name: &str) -> Option<&'static WebGlProfile> {
        BUILTIN_PROFILES
            .iter()
            .copied()
            .find(|profile| profile.name == name)
    }

    pub fn builtin_names() -> Vec<&'static str> {
        BUILTIN_PROFILES
            .iter()
            .map(|profile| profile.name)
            .collect()
    }

    /// Process-wide profile for every realm (windows and workers). WebGL
    /// identity is launch configuration, so it is fixed once before any page
    /// runs; a second install is rejected rather than silently ignored.
    pub fn install(self) -> Result<(), Box<WebGlProfile>> {
        ACTIVE_PROFILE.set(self).map_err(Box::new)
    }

    pub fn active() -> &'static WebGlProfile {
        ACTIVE_PROFILE.get().unwrap_or(&CHROME_WINDOWS_D3D11)
    }

    pub fn with_unmasked(
        mut self,
        vendor: Option<String>,
        renderer: Option<String>,
    ) -> WebGlProfile {
        if let Some(vendor) = vendor {
            self.unmasked_vendor = Cow::Owned(vendor);
        }
        if let Some(renderer) = renderer {
            self.unmasked_renderer = Cow::Owned(renderer);
        }
        self
    }

    pub fn renderer_choice(&self, key: &str) -> Option<&'static WebGlRendererChoice> {
        self.renderer_choices
            .iter()
            .find(|choice| choice.key == key)
    }

    pub fn extensions(&self, webgl2: bool) -> &'static [&'static str] {
        if webgl2 {
            self.webgl2_extensions
        } else {
            self.webgl1_extensions
        }
    }

    pub fn version(&self, webgl2: bool) -> &'static str {
        if webgl2 {
            self.webgl2_version
        } else {
            self.webgl1_version
        }
    }

    pub fn shading_language_version(&self, webgl2: bool) -> &'static str {
        if webgl2 {
            self.webgl2_shading_language_version
        } else {
            self.webgl1_shading_language_version
        }
    }

    pub fn shared_parameter(&self, pname: u32) -> Option<WebGlValue> {
        lookup(self.shared_parameters, pname)
    }

    pub fn webgl2_parameter(&self, pname: u32) -> Option<WebGlValue> {
        lookup(self.webgl2_parameters, pname)
    }

    pub fn max_viewport_dims(&self) -> [i32; 2] {
        match self.shared_parameter(MAX_VIEWPORT_DIMS) {
            Some(Int32Array(&[width, height])) => [width, height],
            other => panic!(
                "WebGL profile {} has malformed MAX_VIEWPORT_DIMS: {other:?}",
                self.name
            ),
        }
    }

    /// `None` for an invalid shader type or precision type (INVALID_ENUM).
    pub fn shader_precision(
        &self,
        shader_type: u32,
        precision_type: u32,
    ) -> Option<WebGlPrecision> {
        const VERTEX_SHADER: u32 = 0x8B31;
        const FRAGMENT_SHADER: u32 = 0x8B30;
        if !matches!(shader_type, VERTEX_SHADER | FRAGMENT_SHADER) {
            return None;
        }
        match precision_type {
            0x8DF0..=0x8DF2 => Some(self.float_precision),
            0x8DF3..=0x8DF5 => Some(self.int_precision),
            _ => None,
        }
    }
}

fn lookup(table: &[(u32, WebGlValue)], pname: u32) -> Option<WebGlValue> {
    table
        .iter()
        .find(|(candidate, _)| *candidate == pname)
        .map(|(_, value)| *value)
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
