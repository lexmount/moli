//! Shared value interfaces. Resource allocation and shader reflection remain
//! owned by the WebGL backend; exposing their types does not create GPU objects.

use crate::interfaces as web_api_interfaces;
use moli_v8_util::{CachedPrivateSlot, get_private_value, throw_type_error, v8str};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance};

pub const PRECISION: &str = "__moliWebGlPrecision";
pub const RANGE_MIN: &str = "__moliWebGlRangeMin";
pub const RANGE_MAX: &str = "__moliWebGlRangeMax";
pub const ACTIVE_SIZE: &str = "__moliWebGlActiveSize";
pub const ACTIVE_TYPE: &str = "__moliWebGlActiveType";
pub const ACTIVE_NAME: &str = "__moliWebGlActiveName";

struct DrawingBufferColorSpace;
impl CachedPrivateSlot for DrawingBufferColorSpace {
    const NAME: &'static str = "__moliWebGlDrawingBufferColorSpace";
}

struct UnpackColorSpace;
impl CachedPrivateSlot for UnpackColorSpace {
    const NAME: &'static str = "__moliWebGlUnpackColorSpace";
}

// Both backends expose these mixin attributes on each concrete interface.
macro_rules! color_space_attributes {
    ($declaration:ident, $interface:ident, $store:literal) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$interface, enumerable, signature)]
        struct $declaration {
            #[webapi(accessor_property, resolved_getter = color_space_getter::<DrawingBufferColorSpace, $store>, resolved_setter = color_space_setter::<DrawingBufferColorSpace, $store>)]
            drawing_buffer_color_space: (),
            #[webapi(accessor_property, resolved_getter = color_space_getter::<UnpackColorSpace, $store>, resolved_setter = color_space_setter::<UnpackColorSpace, $store>)]
            unpack_color_space: (),
        }
    };
}

// The compatibility backend models property state. Native WebGL currently
// uploads and presents sRGB pixels only, so it cannot accept a P3 selection.
color_space_attributes!(WebGlColorSpaces, WebGLRenderingContext, true);
color_space_attributes!(WebGl2ColorSpaces, WebGL2RenderingContext, true);
color_space_attributes!(SrgbWebGl, WebGLRenderingContext, false);
color_space_attributes!(SrgbWebGl2, WebGL2RenderingContext, false);

fn color_space_getter<'s, S: CachedPrivateSlot, const STORE: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if STORE && let Some(value) = S::get(scope, instance.target()) {
        rv.set(value);
    } else {
        rv.set(v8str(scope, "srgb").into());
    }
}

fn color_space_setter<'s, S: CachedPrivateSlot, const STORE: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(value) = args.get(0).to_string(scope) else {
        return;
    };
    const MAX_LENGTH: usize = "display-p3-linear".len();
    if value.length() > MAX_LENGTH {
        return;
    }
    let mut buffer = [std::mem::MaybeUninit::uninit(); MAX_LENGTH];
    let name = value.to_rust_cow_lossy(scope, &mut buffer);
    match name.as_ref() {
        "srgb" | "display-p3" if STORE => S::set(scope, instance.target(), value.into()),
        // Chromium recognizes these PredefinedColorSpace values but gates them
        // on linear color space and HDR support.
        "srgb-linear" | "display-p3-linear" | "rec2020" | "rec2100-hlg" | "rec2100-pq"
        | "rec2100-linear" => throw_type_error(
            scope,
            &format!("'{name}' is not a valid enum value of type PredefinedColorSpace."),
        ),
        // Web IDL enum attribute setters silently ignore unknown strings.
        _ => {}
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WebGLShaderPrecisionFormat, enumerable, signature)]
struct PrecisionAttributes {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, PRECISION))]
    precision: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, RANGE_MIN))]
    range_min: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, RANGE_MAX))]
    range_max: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WEBGLDebugRendererInfo, enumerable)]
struct DebugRendererInfoConstants {
    #[webapi(constant = "UNMASKED_VENDOR_WEBGL", value = 0x9245u32)]
    vendor: (),
    #[webapi(constant = "UNMASKED_RENDERER_WEBGL", value = 0x9246u32)]
    renderer: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WebGLActiveInfo, enumerable, signature)]
struct ActiveInfoAttributes {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, ACTIVE_SIZE))]
    size: (),
    #[webapi(accessor_property = "type", getter = slot_getter, data = v8str(scope, ACTIVE_TYPE))]
    type_: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, ACTIVE_NAME))]
    name: (),
}

pub fn install_srgb_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "WebGLRenderingContext" => SrgbWebGl::initialize_prototype_template(scope, prototype),
        "WebGL2RenderingContext" => SrgbWebGl2::initialize_prototype_template(scope, prototype),
        _ => install_value_template_bindings(scope, template, name),
    }
}

pub fn install_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "WebGLRenderingContext" => {
            WebGlColorSpaces::initialize_prototype_template(scope, prototype)
        }
        "WebGL2RenderingContext" => {
            WebGl2ColorSpaces::initialize_prototype_template(scope, prototype)
        }
        "WebGLShaderPrecisionFormat" => {
            PrecisionAttributes::initialize_prototype_template(scope, prototype)
        }
        "WebGLActiveInfo" => ActiveInfoAttributes::initialize_prototype_template(scope, prototype),
        "WEBGL_debug_renderer_info" => {
            DebugRendererInfoConstants::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(value) = get_private_value(scope, args.this(), &slot) {
        rv.set(value);
    }
}
