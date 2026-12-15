use crate::canvas_context_values::CANVAS_OWNER_SLOT;
use crate::interfaces as web_api_interfaces;
use crate::webgl_values as interfaces;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_value, set_private_value,
    throw_type_error, v8_string, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject, WebApiValue};
use moli_webidl as webidl;

mod extension_shapes;
mod extensions;
mod profile;
mod texture_upload;

pub use profile::{
    BUILTIN_PROFILES, CHROME_MACOS_METAL, CHROME_MACOS_METAL_DEFAULT_RENDERER,
    CHROME_WINDOWS_D3D11, WebGlContextAttributeDefaults, WebGlPrecision, WebGlProfile,
    WebGlRendererChoice, WebGlValue,
};

const WEBGL_VIEWPORT_SLOT: &str = "__moliWebGlViewport";
const WEBGL_SCISSOR_SLOT: &str = "__moliWebGlScissor";
const WEBGL_CLEAR_COLOR_SLOT: &str = "__moliWebGlClearColor";
const WEBGL_COLOR_MASK_SLOT: &str = "__moliWebGlColorMask";
const WEBGL_DEPTH_RANGE_SLOT: &str = "__moliWebGlDepthRange";
const WEBGL_BLEND_COLOR_SLOT: &str = "__moliWebGlBlendColor";
const WEBGL_ERROR_SLOT: &str = "__moliWebGlError";
const WEBGL_VIEWPORT: u32 = 0x0BA2;
const WEBGL_SCISSOR_BOX: u32 = 0x0C10;
const WEBGL_COLOR_CLEAR_VALUE: u32 = 0x0C22;
const WEBGL_COLOR_WRITEMASK: u32 = 0x0C23;
const WEBGL_DEPTH_RANGE: u32 = 0x0B70;
const WEBGL_BLEND_COLOR: u32 = 0x8005;
const WEBGL_INVALID_ENUM: u32 = 0x0500;
const WEBGL_INVALID_VALUE: u32 = 0x0501;
const WEBGL_INVALID_OPERATION: u32 = 0x0502;
const WEBGL2_DRAWING_BUFFER_COLOR_SPACE_SLOT: &str = "__moliWebGl2DrawingBufferColorSpace";
const WEBGL2_UNPACK_COLOR_SPACE_SLOT: &str = "__moliWebGl2UnpackColorSpace";
const WEBGL2_COLOR_SPACE_SLOTS: &[&str] = &[
    WEBGL2_DRAWING_BUFFER_COLOR_SPACE_SLOT,
    WEBGL2_UNPACK_COLOR_SPACE_SLOT,
];

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.getExtension")]
struct WebGlGetExtensionArgs {
    #[webidl(required)]
    name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.getParameter")]
struct WebGlGetParameterArgs {
    #[webidl(required)]
    pname: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.viewport")]
struct WebGlViewportArgs {
    #[webidl(required)]
    x: i32,
    #[webidl(required)]
    y: i32,
    #[webidl(required)]
    width: i32,
    #[webidl(required)]
    height: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.scissor")]
struct WebGlScissorArgs {
    #[webidl(required)]
    x: i32,
    #[webidl(required)]
    y: i32,
    #[webidl(required)]
    width: i32,
    #[webidl(required)]
    height: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.clearColor")]
struct WebGlClearColorArgs {
    #[webidl(required, converter = "unrestricted_float")]
    red: f32,
    #[webidl(required, converter = "unrestricted_float")]
    green: f32,
    #[webidl(required, converter = "unrestricted_float")]
    blue: f32,
    #[webidl(required, converter = "unrestricted_float")]
    alpha: f32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.blendColor")]
struct WebGlBlendColorArgs {
    #[webidl(required, converter = "unrestricted_float")]
    red: f32,
    #[webidl(required, converter = "unrestricted_float")]
    green: f32,
    #[webidl(required, converter = "unrestricted_float")]
    blue: f32,
    #[webidl(required, converter = "unrestricted_float")]
    alpha: f32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.colorMask")]
struct WebGlColorMaskArgs {
    #[webidl(required)]
    red: bool,
    #[webidl(required)]
    green: bool,
    #[webidl(required)]
    blue: bool,
    #[webidl(required)]
    alpha: bool,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.depthRange")]
struct WebGlDepthRangeArgs {
    #[webidl(required, converter = "unrestricted_float")]
    near: f32,
    #[webidl(required, converter = "unrestricted_float")]
    far: f32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.getProgramParameter")]
struct WebGlGetProgramParameterArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::WebGLProgram)]
    _program: v8::Local<'s, v8::Object>,
    #[webidl(required)]
    pname: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.getActiveAttrib")]
struct WebGlGetActiveAttribArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::WebGLProgram)]
    _program: v8::Local<'s, v8::Object>,
    #[webidl(required)]
    _index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.getActiveUniform")]
struct WebGlGetActiveUniformArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::WebGLProgram)]
    _program: v8::Local<'s, v8::Object>,
    #[webidl(required)]
    _index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.bindTexture")]
struct WebGlBindTextureArgs<'s> {
    #[webidl(required)]
    _target: u32,
    #[webidl(required, nullable, interface = web_api_interfaces::WebGLTexture)]
    _texture: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.texParameteri")]
struct WebGlTexParameteriArgs {
    #[webidl(required)]
    _target: u32,
    #[webidl(required)]
    _pname: u32,
    #[webidl(required)]
    _param: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.clearDepth")]
struct WebGlClearDepthArgs {
    #[webidl(required, converter = "unrestricted_float")]
    _depth: f32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.clearStencil")]
struct WebGlClearStencilArgs {
    #[webidl(required)]
    _s: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.frontFace")]
struct WebGlFrontFaceArgs {
    #[webidl(required)]
    _mode: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.cullFace")]
struct WebGlCullFaceArgs {
    #[webidl(required)]
    _mode: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.depthMask")]
struct WebGlDepthMaskArgs {
    #[webidl(required)]
    _flag: bool,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.stencilMask")]
struct WebGlStencilMaskArgs {
    #[webidl(required)]
    _mask: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.disable")]
struct WebGlDisableArgs {
    #[webidl(required)]
    _cap: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.drawElements")]
struct WebGlDrawElementsArgs {
    #[webidl(required)]
    _mode: u32,
    #[webidl(required)]
    _count: i32,
    #[webidl(required)]
    _type: u32,
    #[webidl(required, converter = "long_long")]
    _offset: i64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGL2RenderingContext.bindVertexArray")]
struct WebGlBindVertexArrayArgs<'s> {
    #[webidl(required, nullable, interface = web_api_interfaces::WebGLVertexArrayObject)]
    _vertex_array: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGL2RenderingContext.deleteVertexArray")]
struct WebGlDeleteVertexArrayArgs<'s> {
    #[webidl(required, nullable, interface = web_api_interfaces::WebGLVertexArrayObject)]
    _vertex_array: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.deleteBuffer")]
struct WebGlDeleteBufferArgs<'s> {
    #[webidl(required, nullable, interface = web_api_interfaces::WebGLBuffer)]
    _buffer: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.uniform3f")]
struct WebGlUniform3fArgs<'s> {
    #[webidl(required, nullable, interface = web_api_interfaces::WebGLUniformLocation)]
    _location: Option<v8::Local<'s, v8::Object>>,
    #[webidl(required, converter = "unrestricted_float")]
    _x: f32,
    #[webidl(required, converter = "unrestricted_float")]
    _y: f32,
    #[webidl(required, converter = "unrestricted_float")]
    _z: f32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.uniform4f")]
struct WebGlUniform4fArgs<'s> {
    #[webidl(required, nullable, interface = web_api_interfaces::WebGLUniformLocation)]
    _location: Option<v8::Local<'s, v8::Object>>,
    #[webidl(required, converter = "unrestricted_float")]
    _x: f32,
    #[webidl(required, converter = "unrestricted_float")]
    _y: f32,
    #[webidl(required, converter = "unrestricted_float")]
    _z: f32,
    #[webidl(required, converter = "unrestricted_float")]
    _w: f32,
}

#[derive(WebApiObject)]
#[webapi(fragment)]
struct WebGlContextStateDeclaration {
    #[webapi(slot = WEBGL_VIEWPORT_SLOT, constructor_default = [0, 0, 300, 150])]
    viewport: [i32; 4],
    #[webapi(slot = WEBGL_SCISSOR_SLOT, constructor_default = [0, 0, 300, 150])]
    scissor: [i32; 4],
    #[webapi(slot = WEBGL_CLEAR_COLOR_SLOT, constructor_default = [0.0; 4])]
    clear_color: [f32; 4],
    #[webapi(slot = WEBGL_COLOR_MASK_SLOT, constructor_default = [true; 4])]
    color_mask: [bool; 4],
    #[webapi(slot = WEBGL_DEPTH_RANGE_SLOT, constructor_default = [0.0, 1.0])]
    depth_range: [f32; 2],
    #[webapi(slot = WEBGL_BLEND_COLOR_SLOT, constructor_default = [0.0; 4])]
    blend_color: [f32; 4],
    #[webapi(slot = WEBGL_ERROR_SLOT, constructor_default = 0)]
    error: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGL2RenderingContext.getInternalformatParameter")]
struct WebGl2GetInternalformatParameterArgs {
    #[webidl(required)]
    target: u32,
    #[webidl(required)]
    internalformat: u32,
    #[webidl(required)]
    pname: u32,
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::WebGLBuffer,
    fallback_to_string_tag = "WebGLBuffer"
)]
struct WebGlBufferHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::WebGLTexture)]
struct WebGlTextureHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::WebGLVertexArrayObject)]
struct WebGlVertexArrayHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::WebGLProgram,
    fallback_to_string_tag = "WebGLProgram"
)]
struct WebGlProgramHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::WebGLShader,
    fallback_to_string_tag = "WebGLShader"
)]
struct WebGlShaderHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::WebGLUniformLocation,
    fallback_to_string_tag = "WebGLUniformLocation"
)]
struct WebGlUniformLocationHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::WebGLFramebuffer,
    fallback_to_string_tag = "WebGLFramebuffer"
)]
struct WebGlFramebufferHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::WebGLRenderbuffer,
    fallback_to_string_tag = "WebGLRenderbuffer"
)]
struct WebGlRenderbufferHandleDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::WebGL2RenderingContext, require_prototype)]
struct WebGl2ContextObjectDeclaration {
    #[webapi(slot = WEBGL2_DRAWING_BUFFER_COLOR_SPACE_SLOT)]
    drawing_buffer_color_space: String,
    #[webapi(slot = WEBGL2_UNPACK_COLOR_SPACE_SLOT)]
    unpack_color_space: String,
}

pub const WEBGL_CONSTANTS: &[(&str, u32)] = &[
    ("VIEWPORT", WEBGL_VIEWPORT),
    ("SCISSOR_BOX", WEBGL_SCISSOR_BOX),
    ("COLOR_CLEAR_VALUE", WEBGL_COLOR_CLEAR_VALUE),
    ("COLOR_WRITEMASK", WEBGL_COLOR_WRITEMASK),
    ("DEPTH_RANGE", WEBGL_DEPTH_RANGE),
    ("BLEND_COLOR", WEBGL_BLEND_COLOR),
    ("NO_ERROR", 0),
    ("INVALID_ENUM", WEBGL_INVALID_ENUM),
    ("INVALID_VALUE", WEBGL_INVALID_VALUE),
    ("INVALID_OPERATION", WEBGL_INVALID_OPERATION),
    ("DEPTH_TEST", 0x0B71),
    ("LEQUAL", 0x0203),
    ("COLOR_BUFFER_BIT", 0x4000),
    ("DEPTH_BUFFER_BIT", 0x0100),
    ("STENCIL_BUFFER_BIT", 0x0400),
    ("ARRAY_BUFFER", 0x8892),
    ("ELEMENT_ARRAY_BUFFER", 0x8893),
    ("STATIC_DRAW", 0x88E4),
    ("VERTEX_SHADER", 0x8B31),
    ("FRAGMENT_SHADER", 0x8B30),
    ("COMPILE_STATUS", 0x8B81),
    ("LINK_STATUS", 0x8B82),
    ("VALIDATE_STATUS", 0x8B83),
    ("DELETE_STATUS", 0x8B80),
    ("ACTIVE_ATTRIBUTES", 0x8B89),
    ("ACTIVE_UNIFORMS", 0x8B86),
    ("FLOAT", 0x1406),
    ("UNSIGNED_BYTE", 0x1401),
    ("UNSIGNED_SHORT", 0x1403),
    ("TRIANGLES", 0x0004),
    ("TRIANGLE_STRIP", 0x0005),
    ("TEXTURE_2D", 0x0DE1),
    ("TEXTURE_CUBE_MAP", 0x8513),
    ("TEXTURE_CUBE_MAP_POSITIVE_X", 0x8515),
    ("TEXTURE_MIN_FILTER", 0x2801),
    ("TEXTURE_MAG_FILTER", 0x2800),
    ("RGBA", 0x1908),
    ("NEAREST", 0x2600),
    ("LINEAR", 0x2601),
    ("NEAREST_MIPMAP_NEAREST", 0x2700),
    ("LINEAR_MIPMAP_NEAREST", 0x2701),
    ("NEAREST_MIPMAP_LINEAR", 0x2702),
    ("LINEAR_MIPMAP_LINEAR", 0x2703),
    ("REPEAT", 0x2901),
    ("CLAMP_TO_EDGE", 0x812F),
    ("MIRRORED_REPEAT", 0x8370),
    ("CULL_FACE", 0x0B44),
    ("BLEND", 0x0BE2),
    ("SCISSOR_TEST", 0x0C11),
    ("STENCIL_TEST", 0x0B90),
    ("POLYGON_OFFSET_FILL", 0x8037),
    ("SAMPLE_ALPHA_TO_COVERAGE", 0x809E),
    ("BACK", 0x0405),
    ("CCW", 0x0901),
    ("FUNC_ADD", 0x8006),
    ("FUNC_SUBTRACT", 0x800A),
    ("FUNC_REVERSE_SUBTRACT", 0x800B),
    ("ZERO", 0),
    ("ONE", 1),
    ("SRC_COLOR", 0x0300),
    ("ONE_MINUS_SRC_COLOR", 0x0301),
    ("SRC_ALPHA", 0x0302),
    ("ONE_MINUS_SRC_ALPHA", 0x0303),
    ("DST_ALPHA", 0x0304),
    ("ONE_MINUS_DST_ALPHA", 0x0305),
    ("DST_COLOR", 0x0306),
    ("ONE_MINUS_DST_COLOR", 0x0307),
    ("SRC_ALPHA_SATURATE", 0x0308),
    ("CONSTANT_COLOR", 0x8001),
    ("ONE_MINUS_CONSTANT_COLOR", 0x8002),
    ("CONSTANT_ALPHA", 0x8003),
    ("ONE_MINUS_CONSTANT_ALPHA", 0x8004),
    ("NEVER", 0x0200),
    ("LESS", 0x0201),
    ("EQUAL", 0x0202),
    ("GREATER", 0x0204),
    ("NOTEQUAL", 0x0205),
    ("GEQUAL", 0x0206),
    ("ALWAYS", 0x0207),
    ("ALIASED_POINT_SIZE_RANGE", 0x846D),
    ("ALIASED_LINE_WIDTH_RANGE", 0x846E),
    ("RED_BITS", 0x0D52),
    ("GREEN_BITS", 0x0D53),
    ("BLUE_BITS", 0x0D54),
    ("ALPHA_BITS", 0x0D55),
    ("DEPTH_BITS", 0x0D56),
    ("STENCIL_BITS", 0x0D57),
    ("SUBPIXEL_BITS", 0x0D50),
    ("SAMPLE_BUFFERS", 0x80A8),
    ("SAMPLES", 0x80A9),
    ("IMPLEMENTATION_COLOR_READ_TYPE", 0x8B9A),
    ("IMPLEMENTATION_COLOR_READ_FORMAT", 0x8B9B),
    ("COMPRESSED_TEXTURE_FORMATS", 0x86A3),
    ("MAX_TEXTURE_SIZE", 0x0D33),
    ("MAX_VIEWPORT_DIMS", 0x0D3A),
    ("VENDOR", 0x1F00),
    ("RENDERER", 0x1F01),
    ("VERSION", 0x1F02),
    ("MAX_VERTEX_ATTRIBS", 0x8869),
    ("MAX_TEXTURE_IMAGE_UNITS", 0x8872),
    ("MAX_CUBE_MAP_TEXTURE_SIZE", 0x851C),
    ("MAX_RENDERBUFFER_SIZE", 0x84E8),
    ("MAX_VERTEX_TEXTURE_IMAGE_UNITS", 0x8B4C),
    ("MAX_COMBINED_TEXTURE_IMAGE_UNITS", 0x8B4D),
    ("SHADING_LANGUAGE_VERSION", 0x8B8C),
    ("MAX_VERTEX_UNIFORM_VECTORS", 0x8DFB),
    ("MAX_VARYING_VECTORS", 0x8DFC),
    ("MAX_FRAGMENT_UNIFORM_VECTORS", 0x8DFD),
    ("LOW_FLOAT", 0x8DF0),
    ("MEDIUM_FLOAT", 0x8DF1),
    ("HIGH_FLOAT", 0x8DF2),
    ("LOW_INT", 0x8DF3),
    ("MEDIUM_INT", 0x8DF4),
    ("HIGH_INT", 0x8DF5),
];

pub const WEBGL2_CONSTANTS: &[(&str, u32)] = &[
    ("TEXTURE_3D", 0x806F),
    ("TEXTURE_2D_ARRAY", 0x8C1A),
    ("MIN", 0x8007),
    ("MAX", 0x8008),
    ("MAX_3D_TEXTURE_SIZE", 0x8073),
    ("MAX_ELEMENTS_VERTICES", 0x80E8),
    ("MAX_ELEMENTS_INDICES", 0x80E9),
    ("MAX_TEXTURE_LOD_BIAS", 0x84FD),
    ("MAX_DRAW_BUFFERS", 0x8824),
    ("MAX_FRAGMENT_UNIFORM_COMPONENTS", 0x8B49),
    ("MAX_VERTEX_UNIFORM_COMPONENTS", 0x8B4A),
    ("MAX_ARRAY_TEXTURE_LAYERS", 0x88FF),
    ("MAX_PROGRAM_TEXEL_OFFSET", 0x8905),
    ("MIN_PROGRAM_TEXEL_OFFSET", 0x8904),
    ("MAX_VARYING_COMPONENTS", 0x8B4B),
    ("MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS", 0x8C80),
    ("MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS", 0x8C8A),
    ("MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS", 0x8C8B),
    ("MAX_COLOR_ATTACHMENTS", 0x8CDF),
    ("MAX_SAMPLES", 0x8D57),
    ("MAX_VERTEX_UNIFORM_BLOCKS", 0x8A2B),
    ("MAX_FRAGMENT_UNIFORM_BLOCKS", 0x8A2D),
    ("MAX_COMBINED_UNIFORM_BLOCKS", 0x8A2E),
    ("MAX_UNIFORM_BUFFER_BINDINGS", 0x8A2F),
    ("MAX_UNIFORM_BLOCK_SIZE", 0x8A30),
    ("MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS", 0x8A31),
    ("MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS", 0x8A33),
    ("UNIFORM_BUFFER_OFFSET_ALIGNMENT", 0x8A34),
    ("MAX_VERTEX_OUTPUT_COMPONENTS", 0x9122),
    ("MAX_FRAGMENT_INPUT_COMPONENTS", 0x9125),
    ("MAX_SERVER_WAIT_TIMEOUT", 0x9111),
    ("MAX_ELEMENT_INDEX", 0x8D6B),
    ("MAX_CLIENT_WAIT_TIMEOUT_WEBGL", 0x9247),
    ("RENDERBUFFER", 0x8D41),
    ("FRAMEBUFFER", 0x8D40),
    ("COLOR_ATTACHMENT0", 0x8CE0),
    ("FRAMEBUFFER_COMPLETE", 0x8CD5),
    ("R8", 0x8229),
    ("RG8", 0x822B),
    ("RGB8", 0x8051),
    ("RGBA8", 0x8058),
    ("RGB10_A2", 0x8059),
    ("RGBA4", 0x8056),
    ("RGB5_A1", 0x8057),
    ("RGB565", 0x8D62),
    ("SRGB8_ALPHA8", 0x8C43),
    ("DEPTH_COMPONENT16", 0x81A5),
    ("DEPTH_COMPONENT24", 0x81A6),
    ("DEPTH_COMPONENT32F", 0x8CAC),
    ("STENCIL_INDEX8", 0x8D48),
    ("DEPTH24_STENCIL8", 0x88F0),
    ("DEPTH32F_STENCIL8", 0x8CAD),
    ("R16F", 0x822D),
    ("R32F", 0x822E),
    ("RG16F", 0x822F),
    ("RG32F", 0x8230),
    ("RGBA16F", 0x881A),
    ("RGBA32F", 0x8814),
    ("R11F_G11F_B10F", 0x8C3A),
];

fn webgl_array_value<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[T],
) -> Option<v8::Local<'s, v8::Value>>
where
    T: WebApiValue<'s>,
{
    values.to_v8_value(scope)
}

pub fn webgl_get_supported_extensions_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let webgl2 = is_webgl2_context(scope, args.this());
    let names = WebGlProfile::active().extensions(webgl2);
    let value = webgl_array_value(scope, names).unwrap_or_else(|| v8::Array::new(scope, 0).into());
    rv.set(value);
}

/// Advertised names return one cached object per context; anything else is null.
pub fn webgl_get_extension_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlGetExtensionArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let context = args.this();
    let webgl2 = is_webgl2_context(scope, context);
    let Some(&name) = WebGlProfile::active()
        .extensions(webgl2)
        .iter()
        .find(|name| **name == parsed.name)
    else {
        rv.set_null();
        return;
    };
    if let Some(existing) = extensions::enabled_extension(scope, context, name) {
        rv.set(existing.into());
        return;
    }
    let built = match name {
        "WEBGL_debug_renderer_info" => build_webgl_debug_renderer_info_object(scope),
        "WEBGL_lose_context" => build_webgl_lose_context_object(scope),
        // Profiles may only list names with a shape; `profile_tests` enforces it.
        _ => extensions::extension_shape(name)
            .and_then(|shape| extensions::build_stub_extension(scope, shape)),
    };
    let Some(extension) = built else {
        throw_type_error(scope, &format!("Failed to create WebGL extension {name}"));
        return;
    };
    if extensions::remember_enabled_extension(scope, context, name, extension).is_none() {
        throw_type_error(scope, &format!("Failed to enable WebGL extension {name}"));
        return;
    }
    rv.set(extension.into());
}

fn extension_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    name: &str,
) -> bool {
    extensions::enabled_extension(scope, context, name).is_some()
}

fn webgl_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: WebGlValue,
) -> v8::Local<'s, v8::Value> {
    match value {
        // GLint64 / GLuint limits (e.g. MAX_ELEMENT_INDEX) exceed i32.
        WebGlValue::Int(value) => v8::Number::new(scope, value as f64).into(),
        WebGlValue::Float(value) => v8::Number::new(scope, value).into(),
        WebGlValue::Int32Array(values) => webgl_int32_array(scope, values),
        WebGlValue::Float32Array(values) => webgl_float32_array(scope, values),
        WebGlValue::Uint32Array(values) => webgl_uint32_array(scope, values),
    }
}

/// Every identity value comes from the active [`WebGlProfile`]; WebGL1 and
/// WebGL2 differ only in version strings and the WebGL2-only pnames.
pub fn webgl_get_parameter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlGetParameterArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let context = args.this();
    if return_webgl_state_parameter(scope, context, parsed.pname, &mut rv) {
        return;
    }
    let webgl2 = is_webgl2_context(scope, context);
    let profile = WebGlProfile::active();
    let value: Option<v8::Local<'_, v8::Value>> = match parsed.pname {
        0x1F00 => v8_string(scope, profile.vendor).map(Into::into),
        0x1F01 => v8_string(scope, profile.renderer).map(Into::into),
        0x1F02 => v8_string(scope, profile.version(webgl2)).map(Into::into),
        0x8B8C => v8_string(scope, profile.shading_language_version(webgl2)).map(Into::into),
        profile::UNMASKED_VENDOR_WEBGL
            if extension_enabled(scope, context, "WEBGL_debug_renderer_info") =>
        {
            v8_string(scope, &profile.unmasked_vendor).map(Into::into)
        }
        profile::UNMASKED_RENDERER_WEBGL
            if extension_enabled(scope, context, "WEBGL_debug_renderer_info") =>
        {
            v8_string(scope, &profile.unmasked_renderer).map(Into::into)
        }
        profile::MAX_TEXTURE_MAX_ANISOTROPY_EXT
            if extension_enabled(scope, context, "EXT_texture_filter_anisotropic") =>
        {
            Some(v8::Number::new(scope, profile.max_anisotropy).into())
        }
        // WEBGL_draw_buffers reuses the WebGL2 pnames and values.
        profile::MAX_DRAW_BUFFERS | profile::MAX_COLOR_ATTACHMENTS
            if !webgl2 && extension_enabled(scope, context, "WEBGL_draw_buffers") =>
        {
            profile
                .webgl2_parameter(parsed.pname)
                .map(|value| webgl_value(scope, value))
        }
        pname => profile
            .shared_parameter(pname)
            .or_else(|| webgl2.then(|| profile.webgl2_parameter(pname)).flatten())
            .map(|value| webgl_value(scope, value)),
    };
    match value {
        Some(value) => rv.set(value),
        None => {
            set_webgl_error(scope, context, WEBGL_INVALID_ENUM);
            rv.set_null();
        }
    }
}

pub fn webgl2_get_internalformat_parameter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGl2GetInternalformatParameterArgs>(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    const RENDERBUFFER: u32 = 0x8D41;
    const SAMPLES: u32 = 0x80A9;
    const MULTISAMPLED_FORMATS: &[u32] = &[
        0x8056, 0x8057, 0x8D62, 0x81A5, 0x8D48, 0x8051, 0x8058, 0x8059, 0x81A6, 0x8C43, 0x8CAC,
        0x8CAD, 0x88F0, 0x8229, 0x822B,
    ];
    let samples = if parsed.target == RENDERBUFFER
        && parsed.pname == SAMPLES
        && MULTISAMPLED_FORMATS.contains(&parsed.internalformat)
    {
        &[4][..]
    } else {
        &[][..]
    };
    rv.set(webgl_int32_array(scope, samples));
}

fn webgl_int32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[i32],
) -> v8::Local<'s, v8::Value> {
    let mut bytes = Vec::with_capacity(std::mem::size_of_val(values));
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    let backing_store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &backing_store);
    v8::Int32Array::new(scope, buffer, 0, values.len())
        .expect("WebGL Int32Array construction should succeed")
        .into()
}

fn webgl_uint32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[u32],
) -> v8::Local<'s, v8::Value> {
    let mut bytes = Vec::with_capacity(std::mem::size_of_val(values));
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    let backing_store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &backing_store);
    v8::Uint32Array::new(scope, buffer, 0, values.len())
        .expect("WebGL Uint32Array construction should succeed")
        .into()
}

fn webgl_float32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[f32],
) -> v8::Local<'s, v8::Value> {
    let bytes = values
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect();
    let backing_store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &backing_store);
    v8::Float32Array::new(scope, buffer, 0, values.len())
        .expect("WebGL Float32Array construction should succeed")
        .into()
}

pub fn webgl_create_buffer_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlBufferHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLBuffer handle declaration should bind");
    rv.set(value.into());
}

fn webgl_create_texture_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlTextureHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLTexture handle declaration should bind");
    rv.set(value.into());
}

fn webgl_create_vertex_array_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = new_vertex_array_handle(scope)
        .expect("WebGLVertexArrayObject handle declaration should bind");
    rv.set(value.into());
}

fn new_vertex_array_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebGlVertexArrayHandleDeclaration::new().bind(scope).ok()
}

pub fn webgl_create_framebuffer_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlFramebufferHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLFramebuffer handle declaration should bind");
    rv.set(value.into());
}

pub fn webgl_create_renderbuffer_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlRenderbufferHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLRenderbuffer handle declaration should bind");
    rv.set(value.into());
}

pub fn webgl_check_framebuffer_status_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Integer::new(scope, 0x8CD5).into());
}

pub fn webgl_create_program_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlProgramHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLProgram handle declaration should bind");
    rv.set(value.into());
}

pub fn webgl_create_shader_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlShaderHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLShader handle declaration should bind");
    rv.set(value.into());
}

pub fn webgl_uniform_location_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlUniformLocationHandleDeclaration::new()
        .bind(scope)
        .expect("WebGLUniformLocation handle declaration should bind");
    rv.set(value.into());
}

pub fn webgl_get_attrib_location_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Integer::new(scope, 0).into());
}

pub fn webgl_get_error_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(error) = get_private_value(scope, args.this(), WEBGL_ERROR_SLOT) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(error);
    set_private_value(
        scope,
        args.this(),
        WEBGL_ERROR_SLOT,
        v8::Integer::new(scope, 0).into(),
    );
}

fn set_webgl_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    error: u32,
) {
    if get_private_value(scope, context, WEBGL_ERROR_SLOT)
        .and_then(|value| value.uint32_value(scope))
        == Some(0)
    {
        set_private_value(
            scope,
            context,
            WEBGL_ERROR_SLOT,
            v8::Integer::new_from_unsigned(scope, error).into(),
        );
    }
}

fn webgl_get_program_parameter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlGetProgramParameterArgs>(scope, &args) else {
        return;
    };
    match parsed.pname {
        0x8B82 | 0x8B83 => rv.set_bool(true), // LINK_STATUS / VALIDATE_STATUS
        0x8B80 => rv.set_bool(false),         // DELETE_STATUS
        // The compatibility context does not compile shaders, so there are no
        // reflected variables. Counts must still be GLint, not boolean status.
        0x8B89 | 0x8B86 => rv.set_int32(0), // ACTIVE_ATTRIBUTES / ACTIVE_UNIFORMS
        _ => {
            set_webgl_error(scope, args.this(), WEBGL_INVALID_ENUM);
            rv.set_null();
        }
    }
}

fn webgl_get_active_info<'s, T: webidl::WebIdlArguments<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if webidl::parse_args::<T>(scope, &args).is_some() {
        set_webgl_error(scope, args.this(), WEBGL_INVALID_VALUE);
        rv.set_null();
    }
}

fn webgl_scissor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlScissorArgs>(scope, &args) else {
        return;
    };
    if parsed.width < 0 || parsed.height < 0 {
        set_webgl_error(scope, args.this(), WEBGL_INVALID_VALUE);
        return;
    }
    set_webgl_array_state(
        scope,
        args.this(),
        WEBGL_SCISSOR_SLOT,
        [parsed.x, parsed.y, parsed.width, parsed.height],
    );
}

fn webgl_clear_color_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlClearColorArgs>(scope, &args) else {
        return;
    };
    let values = [parsed.red, parsed.green, parsed.blue, parsed.alpha];
    // Blink sanitizes NaN before passing clearColor to GL, but keeps finite
    // out-of-range values in the queried state.
    let values = std::array::from_fn::<_, 4, _>(|index| {
        if values[index].is_nan() {
            if index == 3 { 1.0 } else { 0.0 }
        } else {
            values[index]
        }
    });
    set_webgl_array_state(scope, args.this(), WEBGL_CLEAR_COLOR_SLOT, values);
}

fn webgl_blend_color_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlBlendColorArgs>(scope, &args) else {
        return;
    };
    let mut values = [parsed.red, parsed.green, parsed.blue, parsed.alpha];
    if !is_webgl2_context(scope, args.this()) {
        values = values.map(|value| value.clamp(0.0, 1.0));
    }
    set_webgl_array_state(scope, args.this(), WEBGL_BLEND_COLOR_SLOT, values);
}

fn webgl_color_mask_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlColorMaskArgs>(scope, &args) else {
        return;
    };
    set_webgl_array_state(
        scope,
        args.this(),
        WEBGL_COLOR_MASK_SLOT,
        [parsed.red, parsed.green, parsed.blue, parsed.alpha],
    );
}

fn webgl_depth_range_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlDepthRangeArgs>(scope, &args) else {
        return;
    };
    if parsed.near > parsed.far {
        set_webgl_error(scope, args.this(), WEBGL_INVALID_OPERATION);
        return;
    }
    // ANGLE clamps each endpoint after comparing the original arguments,
    // with NaN falling through to the lower bound.
    let values =
        [parsed.near, parsed.far].map(|value| if value > 0.0 { value.min(1.0) } else { 0.0 });
    set_webgl_array_state(scope, args.this(), WEBGL_DEPTH_RANGE_SLOT, values);
}

pub fn webgl_viewport_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if get_private_value(scope, args.this(), WEBGL_VIEWPORT_SLOT).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let Some(parsed) = webidl::parse_args::<WebGlViewportArgs>(scope, &args) else {
        return;
    };
    if parsed.width < 0 || parsed.height < 0 {
        // GL errors preserve the previous viewport and remain pending until
        // getError consumes them. WebIDL conversion failures throw instead.
        set_webgl_error(scope, args.this(), WEBGL_INVALID_VALUE);
        return;
    }
    let max_viewport = WebGlProfile::active().max_viewport_dims();
    set_webgl_viewport(
        scope,
        args.this(),
        [
            parsed.x,
            parsed.y,
            parsed.width.min(max_viewport[0]),
            parsed.height.min(max_viewport[1]),
        ],
    );
}

fn set_webgl_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    values: [i32; 4],
) {
    set_webgl_array_state(scope, context, WEBGL_VIEWPORT_SLOT, values);
}

fn set_webgl_array_state<'s, T: WebApiValue<'s>, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    slot: &str,
    values: [T; N],
) {
    let value = values
        .to_v8_value(scope)
        .expect("WebGL state array should bind");
    set_private_value(scope, context, slot, value);
}

fn return_webgl_state_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    pname: u32,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) -> bool {
    let slot = match pname {
        WEBGL_VIEWPORT => WEBGL_VIEWPORT_SLOT,
        WEBGL_SCISSOR_BOX => WEBGL_SCISSOR_SLOT,
        WEBGL_COLOR_CLEAR_VALUE => WEBGL_CLEAR_COLOR_SLOT,
        WEBGL_COLOR_WRITEMASK => WEBGL_COLOR_MASK_SLOT,
        WEBGL_DEPTH_RANGE => WEBGL_DEPTH_RANGE_SLOT,
        WEBGL_BLEND_COLOR => WEBGL_BLEND_COLOR_SLOT,
        _ => return false,
    };
    let Some(array) = get_private_value(scope, context, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        throw_type_error(scope, "Illegal invocation");
        return true;
    };
    // Each query returns a copy; mutating or detaching the result cannot
    // change the context's GL state. This does not claim GPU raster support.
    let values: Vec<_> = (0..array.length())
        .map(|index| array.get_index(scope, index).expect("WebGL state element"))
        .collect();
    if pname == WEBGL_COLOR_WRITEMASK {
        rv.set(v8::Array::new_with_elements(scope, &values).into());
    } else if matches!(pname, WEBGL_VIEWPORT | WEBGL_SCISSOR_BOX) {
        let values: Vec<_> = values
            .iter()
            .map(|value| value.int32_value(scope).unwrap_or_default())
            .collect();
        rv.set(webgl_int32_array(scope, &values));
    } else {
        let values: Vec<_> = values
            .iter()
            .map(|value| value.number_value(scope).unwrap_or_default() as f32)
            .collect();
        rv.set(webgl_float32_array(scope, &values));
    }
    true
}

pub fn init_webgl_context_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    WebGlContextStateDeclaration::new()
        .initialize(scope, context)
        .expect("WebGL context state should initialize");
}

pub fn webgl_boolean_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Boolean::new(scope, true).into());
}

pub fn webgl_get_shader_info_log_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::String::empty(scope).into());
}

pub fn webgl_noop_callback(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}

// The compatibility backend still performs the WebIDL boundary conversions
// for operations that have no GPU work to run.
fn webgl_validate_args<'s, T: webidl::WebIdlArguments<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    webidl::parse_args::<T>(scope, &args);
}

pub fn webgl_get_context_attributes_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = WebGlContextAttributes::from(WebGlProfile::active().context_attributes)
        .bind(scope)
        .expect("WebGL context attributes declaration should bind");
    rv.set(value.into());
}

// Field order is the JS key order; Chrome emits the dictionary keys sorted.
#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct WebGlContextAttributes {
    alpha: bool,
    antialias: bool,
    depth: bool,
    desynchronized: bool,
    fail_if_major_performance_caveat: bool,
    power_preference: &'static str,
    premultiplied_alpha: bool,
    preserve_drawing_buffer: bool,
    stencil: bool,
    xr_compatible: bool,
}

impl From<WebGlContextAttributeDefaults> for WebGlContextAttributes {
    fn from(defaults: WebGlContextAttributeDefaults) -> Self {
        Self {
            alpha: defaults.alpha,
            antialias: defaults.antialias,
            depth: defaults.depth,
            desynchronized: defaults.desynchronized,
            fail_if_major_performance_caveat: defaults.fail_if_major_performance_caveat,
            power_preference: defaults.power_preference,
            premultiplied_alpha: defaults.premultiplied_alpha,
            preserve_drawing_buffer: defaults.preserve_drawing_buffer,
            stencil: defaults.stencil,
            xr_compatible: defaults.xr_compatible,
        }
    }
}

pub fn webgl_is_context_lost_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Boolean::new(scope, false).into());
}

pub fn webgl_get_shader_precision_format_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WebGlGetShaderPrecisionFormatArgs>(scope, &args) else {
        return;
    };
    let Some(format) =
        WebGlProfile::active().shader_precision(parsed.shader_type, parsed.precision_type)
    else {
        set_webgl_error(scope, args.this(), WEBGL_INVALID_ENUM);
        rv.set_null();
        return;
    };
    let value =
        WebGlShaderPrecisionFormat::new(format.precision, format.range_min, format.range_max)
            .bind(scope)
            .expect("WebGL shader precision format declaration should bind");
    rv.set(value.into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "WebGLRenderingContext.getShaderPrecisionFormat")]
struct WebGlGetShaderPrecisionFormatArgs {
    #[webidl(required)]
    shader_type: u32,
    #[webidl(required)]
    precision_type: u32,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::WebGLShaderPrecisionFormat, require_prototype)]
struct WebGlShaderPrecisionFormat {
    #[webapi(slot = interfaces::PRECISION)]
    precision: i32,
    #[webapi(slot = interfaces::RANGE_MIN)]
    range_min: i32,
    #[webapi(slot = interfaces::RANGE_MAX)]
    range_max: i32,
}

pub fn webgl_lose_context_noop_callback(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}

fn is_webgl2_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    web_api_interfaces::WebGL2RenderingContext::is_instance(scope, object)
}

fn webgl2_color_space_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        WEBGL2_COLOR_SPACE_SLOTS,
        "WebGL2RenderingContext color-space slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let value = get_private_value(scope, args.this(), slot)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "srgb".to_owned());
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

fn webgl2_color_space_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        WEBGL2_COLOR_SPACE_SLOTS,
        "WebGL2RenderingContext color-space slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let value = match webidl::convert::<webidl::DomString>(
        scope,
        args.get(0),
        webidl::Context::member("WebGL2RenderingContext", "colorSpace"),
    ) {
        Ok(value) => value.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if !matches!(value.as_str(), "srgb" | "display-p3") {
        throw_type_error(
            scope,
            &format!("'{value}' is not a valid enum value of type PredefinedColorSpace."),
        );
        return;
    }
    if let Some(value) = v8_string(scope, &value) {
        set_private_value(scope, args.this(), slot, value.into());
    }
    rv.set_undefined();
}

/// The drawing buffer follows the owning canvas size, clamped per axis to the
/// profile's MAX_VIEWPORT_DIMS (Chrome may shrink an oversized buffer).
fn webgl_drawing_buffer_size_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let axis = args.data().int32_value(scope).unwrap_or_default();
    let (property, max) = {
        let max = WebGlProfile::active().max_viewport_dims();
        if axis == 0 {
            ("width", max[0])
        } else {
            ("height", max[1])
        }
    };
    let size = get_private_value(scope, args.this(), CANVAS_OWNER_SLOT)
        .and_then(|owner| v8::Local::<v8::Object>::try_from(owner).ok())
        .and_then(|owner| owner.get(scope, v8str(scope, property).into()))
        .and_then(|value| value.uint32_value(scope))
        .unwrap_or(0);
    rv.set_int32(size.min(max.max(0) as u32) as i32);
}

pub fn initialize_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dimensions: Option<(u32, u32)>,
    context: v8::Local<'s, v8::Object>,
) {
    if get_private_value(scope, context, WEBGL_VIEWPORT_SLOT).is_none() {
        return;
    }
    // Only context creation takes the canvas dimensions as the initial
    // viewport and scissor. Resizing the drawing buffer preserves both.
    if let Some((width, height)) = dimensions {
        let max_viewport = WebGlProfile::active().max_viewport_dims();
        set_webgl_array_state(
            scope,
            context,
            WEBGL_SCISSOR_SLOT,
            [
                0,
                0,
                width.min(i32::MAX as u32) as i32,
                height.min(i32::MAX as u32) as i32,
            ],
        );
        set_webgl_viewport(
            scope,
            context,
            [
                0,
                0,
                width.min(max_viewport[0] as u32) as i32,
                height.min(max_viewport[1] as u32) as i32,
            ],
        );
    }
}

#[derive(WebApiObject)]
#[webapi(fragment)]
struct WebGlDebugRendererInfoObjectDeclaration {
    #[webapi(data_property = "UNMASKED_VENDOR_WEBGL")]
    unmasked_vendor_webgl: f64,
    #[webapi(data_property = "UNMASKED_RENDERER_WEBGL")]
    unmasked_renderer_webgl: f64,
}

/// Chromium's context constructors are `[IllegalConstructor]`: only
/// `getContext` creates a context, never the public constructor.
pub fn build_webgl_context_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = web_api_interfaces::WebGLRenderingContext::DESCRIPTOR
        .new_instance(scope)
        .ok()?;
    init_webgl_context_object(scope, object);
    Some(object)
}
pub fn build_webgl2_context_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = WebGl2ContextObjectDeclaration::new("srgb".to_owned(), "srgb".to_owned())
        .bind(scope)
        .ok()?;
    init_webgl_context_object(scope, object);
    Some(object)
}
pub fn build_webgl_debug_renderer_info_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let interface = web_api_interfaces::WEBGLDebugRendererInfo::DESCRIPTOR;
    if let Ok(object) = interface.new_instance(scope) {
        WebGlDebugRendererInfoObjectDeclaration::new(0x9245 as f64, 0x9246 as f64)
            .initialize(scope, object)
            .ok()?;
        return Some(object);
    }
    // Workers expose the constants without the extension's public interface.
    let object = v8::Object::new(scope);
    interface.initialize(scope, object).ok()?;
    for (name, value) in [
        ("UNMASKED_VENDOR_WEBGL", 0x9245),
        ("UNMASKED_RENDERER_WEBGL", 0x9246),
    ] {
        let name = v8::String::new(scope, name)?;
        let defined = object.define_own_property(
            scope,
            name.into(),
            v8::Integer::new(scope, value).into(),
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_DELETE
                | v8::PropertyAttribute::DONT_ENUM,
        );
        if defined != Some(true) {
            return None;
        }
    }
    Some(object)
}
pub fn build_webgl_lose_context_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    web_api_interfaces::WEBGLLoseContext::DESCRIPTOR
        .new_instance(scope)
        .ok()
}

fn is_webgl_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    web_api_interfaces::WebGLRenderingContext::is_instance(scope, receiver)
        || web_api_interfaces::WebGL2RenderingContext::is_instance(scope, receiver)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WebGLRenderingContext, enumerable, receiver = is_webgl_context)]
struct WebGlRenderingContextTemplateMethodsDeclaration {
    #[webapi(method = "viewport", length = 4, callback = webgl_viewport_callback)]
    viewport: (),

    #[webapi(method = "scissor", length = 4, callback = webgl_scissor_callback)]
    scissor: (),

    #[webapi(method = "clearColor", length = 4, callback = webgl_clear_color_callback)]
    clear_color: (),

    #[webapi(method = "blendColor", length = 4, callback = webgl_blend_color_callback)]
    blend_color: (),

    #[webapi(method = "colorMask", length = 4, callback = webgl_color_mask_callback)]
    color_mask: (),

    #[webapi(method = "depthRange", length = 2, callback = webgl_depth_range_callback)]
    depth_range: (),

    // These operations share the existing no-raster compatibility behavior.
    // Resource factories still return branded native WebGL handles.
    #[webapi(method = "createTexture", length = 0, callback = webgl_create_texture_callback)]
    create_texture: (),

    #[webapi(method = "bindTexture", length = 2, callback = webgl_validate_args::<WebGlBindTextureArgs<'_>>)]
    bind_texture: (),

    #[webapi(method = "texParameteri", length = 3, callback = webgl_validate_args::<WebGlTexParameteriArgs>)]
    tex_parameteri: (),

    #[webapi(method = "texImage2D", length = 6, callback = texture_upload::tex_image_2d)]
    tex_image_2d: (),

    #[webapi(method = "clearDepth", length = 1, callback = webgl_validate_args::<WebGlClearDepthArgs>)]
    clear_depth: (),

    #[webapi(method = "clearStencil", length = 1, callback = webgl_validate_args::<WebGlClearStencilArgs>)]
    clear_stencil: (),

    #[webapi(method = "frontFace", length = 1, callback = webgl_validate_args::<WebGlFrontFaceArgs>)]
    front_face: (),

    #[webapi(method = "cullFace", length = 1, callback = webgl_validate_args::<WebGlCullFaceArgs>)]
    cull_face: (),

    #[webapi(method = "depthMask", length = 1, callback = webgl_validate_args::<WebGlDepthMaskArgs>)]
    depth_mask: (),

    #[webapi(method = "stencilMask", length = 1, callback = webgl_validate_args::<WebGlStencilMaskArgs>)]
    stencil_mask: (),

    #[webapi(method = "disable", length = 1, callback = webgl_validate_args::<WebGlDisableArgs>)]
    disable: (),

    #[webapi(method = "enable", length = 1, callback = webgl_noop_callback)]
    enable: (),

    #[webapi(method = "depthFunc", length = 1, callback = webgl_noop_callback)]
    depth_func: (),

    #[webapi(method = "clear", length = 1, callback = webgl_noop_callback)]
    clear: (),

    #[webapi(method = "createBuffer", length = 0, callback = webgl_create_buffer_callback)]
    create_buffer: (),

    #[webapi(method = "deleteBuffer", length = 1, callback = webgl_validate_args::<WebGlDeleteBufferArgs<'_>>)]
    delete_buffer: (),

    #[webapi(method = "bindBuffer", length = 2, callback = webgl_noop_callback)]
    bind_buffer: (),

    #[webapi(method = "bufferData", length = 3, callback = webgl_noop_callback)]
    buffer_data: (),

    #[webapi(method = "createProgram", length = 0, callback = webgl_create_program_callback)]
    create_program: (),

    #[webapi(method = "deleteProgram", length = 1, callback = webgl_noop_callback)]
    delete_program: (),

    #[webapi(method = "createShader", length = 1, callback = webgl_create_shader_callback)]
    create_shader: (),

    #[webapi(method = "shaderSource", length = 2, callback = webgl_noop_callback)]
    shader_source: (),

    #[webapi(method = "compileShader", length = 1, callback = webgl_noop_callback)]
    compile_shader: (),

    #[webapi(method = "deleteShader", length = 1, callback = webgl_noop_callback)]
    delete_shader: (),

    #[webapi(method = "attachShader", length = 2, callback = webgl_noop_callback)]
    attach_shader: (),

    #[webapi(method = "linkProgram", length = 1, callback = webgl_noop_callback)]
    link_program: (),

    #[webapi(method = "useProgram", length = 1, callback = webgl_noop_callback)]
    use_program: (),

    #[webapi(
        method = "getAttribLocation",
        length = 2,
        callback = webgl_get_attrib_location_callback
    )]
    get_attrib_location: (),

    #[webapi(
        method = "getUniformLocation",
        length = 2,
        callback = webgl_uniform_location_callback
    )]
    get_uniform_location: (),

    #[webapi(
        method = "enableVertexAttribArray",
        length = 1,
        callback = webgl_noop_callback
    )]
    enable_vertex_attrib_array: (),

    #[webapi(
        method = "vertexAttribPointer",
        length = 6,
        callback = webgl_noop_callback
    )]
    vertex_attrib_pointer: (),

    #[webapi(method = "uniform2f", length = 3, callback = webgl_noop_callback)]
    uniform2f: (),

    #[webapi(method = "uniform3f", length = 4, callback = webgl_validate_args::<WebGlUniform3fArgs<'_>>)]
    uniform3f: (),

    #[webapi(method = "uniform4f", length = 5, callback = webgl_validate_args::<WebGlUniform4fArgs<'_>>)]
    uniform4f: (),

    #[webapi(method = "uniform1f", length = 2, callback = webgl_noop_callback)]
    uniform1f: (),

    #[webapi(method = "uniform2fv", length = 2, callback = webgl_noop_callback)]
    uniform2fv: (),

    #[webapi(method = "drawArrays", length = 3, callback = webgl_noop_callback)]
    draw_arrays: (),

    #[webapi(method = "drawElements", length = 4, callback = webgl_validate_args::<WebGlDrawElementsArgs>)]
    draw_elements: (),

    #[webapi(method = "getError", length = 0, callback = webgl_get_error_callback)]
    get_error: (),

    #[webapi(method = "getShaderParameter", length = 2, callback = webgl_boolean_callback)]
    get_shader_parameter: (),

    #[webapi(
        method = "getProgramParameter",
        length = 2,
        callback = webgl_get_program_parameter_callback
    )]
    get_program_parameter: (),

    #[webapi(method = "getActiveAttrib", length = 2, callback = webgl_get_active_info::<WebGlGetActiveAttribArgs<'_>>)]
    get_active_attrib: (),

    #[webapi(method = "getActiveUniform", length = 2, callback = webgl_get_active_info::<WebGlGetActiveUniformArgs<'_>>)]
    get_active_uniform: (),

    #[webapi(
        method = "getShaderInfoLog",
        length = 1,
        callback = webgl_get_shader_info_log_callback
    )]
    get_shader_info_log: (),

    #[webapi(
        method = "getProgramInfoLog",
        length = 1,
        callback = webgl_get_shader_info_log_callback
    )]
    get_program_info_log: (),

    #[webapi(
        method = "getSupportedExtensions",
        length = 0,
        callback = webgl_get_supported_extensions_callback
    )]
    get_supported_extensions: (),

    #[webapi(method = "getExtension", length = 1, callback = webgl_get_extension_callback)]
    get_extension: (),

    #[webapi(method = "getParameter", length = 1, callback = webgl_get_parameter_callback)]
    get_parameter: (),

    #[webapi(
        method = "getContextAttributes",
        length = 0,
        callback = webgl_get_context_attributes_callback
    )]
    get_context_attributes: (),

    #[webapi(method = "isContextLost", length = 0, callback = webgl_is_context_lost_callback)]
    is_context_lost: (),

    #[webapi(
        method = "getShaderPrecisionFormat",
        length = 2,
        callback = webgl_get_shader_precision_format_callback
    )]
    get_shader_precision_format: (),

    #[webapi(method = "readPixels", length = 7, callback = webgl_noop_callback)]
    read_pixels: (),

    #[webapi(
        method = "createFramebuffer",
        length = 0,
        callback = webgl_create_framebuffer_callback
    )]
    create_framebuffer: (),

    #[webapi(method = "bindFramebuffer", length = 2, callback = webgl_noop_callback)]
    bind_framebuffer: (),

    #[webapi(
        method = "createRenderbuffer",
        length = 0,
        callback = webgl_create_renderbuffer_callback
    )]
    create_renderbuffer: (),

    #[webapi(method = "bindRenderbuffer", length = 2, callback = webgl_noop_callback)]
    bind_renderbuffer: (),

    #[webapi(method = "renderbufferStorage", length = 4, callback = webgl_noop_callback)]
    renderbuffer_storage: (),

    #[webapi(
        method = "framebufferRenderbuffer",
        length = 4,
        callback = webgl_noop_callback
    )]
    framebuffer_renderbuffer: (),

    #[webapi(
        method = "checkFramebufferStatus",
        length = 1,
        callback = webgl_check_framebuffer_status_callback
    )]
    check_framebuffer_status: (),

    #[webapi(method = "deleteRenderbuffer", length = 1, callback = webgl_noop_callback)]
    delete_renderbuffer: (),

    #[webapi(method = "deleteFramebuffer", length = 1, callback = webgl_noop_callback)]
    delete_framebuffer: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = webgl_drawing_buffer_size_getter_callback,
        data = callback_data_index_value(scope, 0)
    )]
    drawing_buffer_width: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = webgl_drawing_buffer_size_getter_callback,
        data = callback_data_index_value(scope, 1)
    )]
    drawing_buffer_height: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = webgl2_color_space_getter_callback,
        setter = webgl2_color_space_setter_callback,
        data = callback_data_index_value(scope, 0)
    )]
    drawing_buffer_color_space: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = webgl2_color_space_getter_callback,
        setter = webgl2_color_space_setter_callback,
        data = callback_data_index_value(scope, 1)
    )]
    unpack_color_space: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WebGL2RenderingContext, enumerable)]
struct WebGl2RenderingContextTemplateDeclaration {
    #[webapi(method = "texImage3D", length = 10, callback = texture_upload::tex_image_3d)]
    tex_image_3d: (),

    #[webapi(method = "createVertexArray", length = 0, callback = webgl_create_vertex_array_callback)]
    create_vertex_array: (),

    #[webapi(method = "bindVertexArray", length = 1, callback = webgl_validate_args::<WebGlBindVertexArrayArgs<'_>>)]
    bind_vertex_array: (),

    #[webapi(method = "deleteVertexArray", length = 1, callback = webgl_validate_args::<WebGlDeleteVertexArrayArgs<'_>>)]
    delete_vertex_array: (),

    #[webapi(
        method = "getSupportedExtensions",
        length = 0,
        callback = webgl_get_supported_extensions_callback
    )]
    get_supported_extensions: (),

    #[webapi(method = "getExtension", length = 1, callback = webgl_get_extension_callback)]
    get_extension: (),

    #[webapi(method = "getParameter", length = 1, callback = webgl_get_parameter_callback)]
    get_parameter: (),

    #[webapi(
        method = "getInternalformatParameter",
        length = 3,
        callback = webgl2_get_internalformat_parameter_callback
    )]
    get_internalformat_parameter: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WEBGLLoseContext, enumerable)]
struct WebGlLoseContextTemplateMethodsDeclaration {
    #[webapi(method = "loseContext", length = 0, callback = webgl_lose_context_noop_callback)]
    lose_context: (),

    #[webapi(method = "restoreContext", length = 0, callback = webgl_lose_context_noop_callback)]
    restore_context: (),
}

pub fn install_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    interfaces::install_value_template_bindings(scope, template, name);
    match name {
        "WebGLRenderingContext" => {
            let proto = template.prototype_template(scope);
            WebGlRenderingContextTemplateMethodsDeclaration::initialize_prototype_template(
                scope, proto,
            );
        }
        "WebGL2RenderingContext" => {
            let proto = template.prototype_template(scope);
            WebGlRenderingContextTemplateMethodsDeclaration::initialize_prototype_template(
                scope, proto,
            );
            WebGl2RenderingContextTemplateDeclaration::initialize_prototype_template(scope, proto);
        }
        "WEBGL_lose_context" => {
            let proto = template.prototype_template(scope);
            WebGlLoseContextTemplateMethodsDeclaration::initialize_prototype_template(scope, proto);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{WebGlProfile, extensions};

    #[test]
    fn webgl_extension_lookup_is_case_sensitive_and_list_driven() {
        let profile = WebGlProfile::active();
        for webgl2 in [false, true] {
            let names = profile.extensions(webgl2);
            assert!(names.contains(&"WEBGL_debug_renderer_info"));
            assert!(!names.contains(&"webgl_debug_renderer_info"));
        }
        assert!(extensions::extension_shape("EXT_texture_filter_anisotropic").is_some());
        assert!(extensions::extension_shape("ext_texture_filter_anisotropic").is_none());
    }
}
