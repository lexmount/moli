//! Initial 2D context values and OffscreenCanvas construction. Drawing and
//! HTMLCanvasElement write-through remain embedding operations.
pub mod settings;
pub mod transform;

use crate::event_target::SIMPLE_EVENT_TARGET_LISTENERS_SLOT;
use crate::image_data::new_uint8_clamped_array_from_bytes;
use crate::interfaces as web_api_interfaces;
use moli_v8_util::{set_private_value, throw_type_error};
use moli_webapi_declare::{
    WebApiInstance, WebApiInterfaceDescriptor, WebApiObject, WebApiObjectDeclaration,
};
use moli_webidl as webidl;
use std::str::FromStr;

/// Resolve the source during Web IDL conversion. Keep its identity only,
/// since subsequent argument conversions may change or close its pixels.
pub struct CanvasImageSource<'s>(pub WebApiInstance<'s>);

impl<'s> webidl::WebIdlConverter<'s> for CanvasImageSource<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        let source = v8::Local::<v8::Object>::try_from(value)
            .ok()
            .and_then(|object| {
                WebApiInstance::resolve_any(
                    scope,
                    object,
                    &[
                        web_api_interfaces::HTMLImageElement::DESCRIPTOR,
                        web_api_interfaces::SVGImageElement::DESCRIPTOR,
                        web_api_interfaces::HTMLVideoElement::DESCRIPTOR,
                        web_api_interfaces::HTMLCanvasElement::DESCRIPTOR,
                        web_api_interfaces::OffscreenCanvas::DESCRIPTOR,
                        web_api_interfaces::ImageBitmap::DESCRIPTOR,
                        web_api_interfaces::VideoFrame::DESCRIPTOR,
                    ],
                )
            });
        source
            .map(Self)
            .ok_or_else(|| webidl::WebIdlError::cannot_convert(context, "CanvasImageSource"))
    }
}

pub const CANVAS_ORIGIN_CLEAN_SLOT: &str = "__moliCanvasOriginClean";
pub const CANVAS_BACKING_STORE_SLOT: &str = "__moliCanvasBackingStore";
pub const OFFSCREEN_CANVAS_WIDTH_SLOT: &str = "__moliOffscreenCanvasWidth";
pub const OFFSCREEN_CANVAS_HEIGHT_SLOT: &str = "__moliOffscreenCanvasHeight";
pub const CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT: &str =
    "__moliCanvasContextImageSmoothingEnabled";
pub const CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT: &str =
    "__moliCanvasContextImageSmoothingQuality";
#[derive(WebApiObject)]
#[webapi(fragment)]
struct CanvasLikeContextObjectDeclaration {
    #[webapi(
        slot = CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT,
        constructor_default = true
    )]
    image_smoothing_enabled: bool,
    #[webapi(
        slot = CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT,
        constructor_default = "low"
    )]
    image_smoothing_quality: &'static str,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::OffscreenCanvas, require_prototype)]
struct OffscreenCanvasObjectDeclaration {
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),
    #[webapi(slot = OFFSCREEN_CANVAS_WIDTH_SLOT)]
    width: f64,
    #[webapi(slot = OFFSCREEN_CANVAS_HEIGHT_SLOT)]
    height: f64,
}

pub fn init_canvas_like_context_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    CanvasLikeContextObjectDeclaration::new()
        .initialize(scope, object)
        .expect("canvas context declaration should initialize object");
}
#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "OffscreenCanvas")]
struct OffscreenCanvasConstructorArgs {
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    width: u32,
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    height: u32,
}

pub fn offscreen_canvas_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'OffscreenCanvas': Please use the 'new' operator.",
        );
        return;
    }

    let Some(parsed) = webidl::parse_args::<OffscreenCanvasConstructorArgs>(scope, &args) else {
        return;
    };
    if let Some(canvas) =
        bind_offscreen_canvas(scope, Some(args.this()), parsed.width, parsed.height)
    {
        rv.set(canvas.into());
    }
}

fn build_2d_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: WebApiInterfaceDescriptor,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = interface.new_instance(scope).ok()?;
    init_canvas_like_context_object(scope, context);
    Some(context)
}

pub fn build_canvas_rendering_context_2d_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    build_2d_context(
        scope,
        web_api_interfaces::CanvasRenderingContext2D::DESCRIPTOR,
    )
}

pub fn build_offscreen_canvas_rendering_context_2d_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    build_2d_context(
        scope,
        web_api_interfaces::OffscreenCanvasRenderingContext2D::DESCRIPTOR,
    )
}

pub fn build_offscreen_canvas_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    bind_offscreen_canvas(scope, None, width, height)
}

fn bind_offscreen_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    width: u32,
    height: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = OffscreenCanvasObjectDeclaration::new(f64::from(width), f64::from(height))
        .bind_or_initialize(scope, receiver)
        .ok()?;
    crate::event_target::initialize_simple_event_target(scope, object);
    // A fresh OffscreenCanvas has no HTMLCanvasElement or attached context.
    // Allocate its initial pixels once; native drawing attaches its owner later.
    if let Some(bytes) = moli_canvas::byte_len(width, height)
        .and_then(|len| new_uint8_clamped_array_from_bytes(scope, vec![0; len]))
    {
        set_private_value(scope, object, CANVAS_BACKING_STORE_SLOT, bytes.into());
    }
    Some(object)
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr, webidl::WebIdlEnum,
)]
#[webidl(name = "CanvasContextId", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
pub enum CanvasContextKind {
    #[strum(serialize = "2d")]
    TwoD,
    #[strum(serialize = "bitmaprenderer")]
    BitmapRenderer,
    WebGl,
    #[strum(serialize = "webgl2")]
    WebGl2,
    #[strum(serialize = "webgpu")]
    WebGpu,
}

impl CanvasContextKind {
    pub fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }

    pub fn label(self) -> &'static str {
        self.into()
    }
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, strum::EnumString, strum::IntoStaticStr, webidl::WebIdlEnum,
)]
#[webidl(name = "ImageSmoothingQuality", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
pub enum ImageSmoothingQuality {
    Low,
    Medium,
    High,
}

impl ImageSmoothingQuality {
    pub fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }

    pub fn label(self) -> &'static str {
        self.into()
    }
}

#[cfg(test)]
mod canvas_context_kind_tests {
    use super::CanvasContextKind;

    #[test]
    fn canvas_context_kind_parses_supported_context_ids() {
        assert_eq!(
            CanvasContextKind::parse("2d"),
            Some(CanvasContextKind::TwoD)
        );
        assert_eq!(
            CanvasContextKind::parse("webgl"),
            Some(CanvasContextKind::WebGl)
        );
        assert_eq!(
            CanvasContextKind::parse("webgl2"),
            Some(CanvasContextKind::WebGl2)
        );
        assert_eq!(CanvasContextKind::parse("WebGL"), None);
        assert_eq!(
            CanvasContextKind::parse("bitmaprenderer"),
            Some(CanvasContextKind::BitmapRenderer)
        );
        assert_eq!(
            CanvasContextKind::parse("webgpu"),
            Some(CanvasContextKind::WebGpu)
        );
    }
}
