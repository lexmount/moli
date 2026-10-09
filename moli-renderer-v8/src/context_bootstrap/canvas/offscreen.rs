use super::backing_store::{
    attach_canvas_like_context_object, canvas_like_dimensions, canvas_like_has_context,
    canvas_like_origin_clean, canvas_like_pixels_copy, reset_canvas_like_backing_store,
    set_canvas_like_origin_clean, with_canvas_like_pixels_mut,
};
use super::image_bitmap::build_image_bitmap_object;
use super::blob_serialization::CanvasBlobEncodeJob;
use super::*;
use crate::context_bootstrap::{
    simple_event_target_handler_getter_callback, simple_event_target_handler_setter_callback,
};
use crate::util::{
    callback_data_index_value, callback_data_item, get_private_value, set_private_value, v8str,
};
use crate::web_api_interfaces;
use crate::webidl;
use moli_webapi::canvas_context_values::build_offscreen_canvas_rendering_context_2d_object;
use moli_webapi::webgl::{build_webgl_context_object, build_webgl2_context_object};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance};

const OFFSCREEN_CANVAS_CONTEXT_SLOT: &str = "__moliOffscreenCanvasContext";
const OFFSCREEN_CANVAS_CONTEXT_KIND_SLOT: &str = "__moliOffscreenCanvasContextKind";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OffscreenCanvas)]
struct OffscreenCanvasPrototypeAccessorsDeclaration {
    #[webapi(
        accessor_property,
        getter = offscreen_canvas_attribute_getter_callback,
        setter = offscreen_canvas_attribute_setter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    width: (),
    #[webapi(
        accessor_property,
        getter = offscreen_canvas_attribute_getter_callback,
        setter = offscreen_canvas_attribute_setter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    height: (),
    #[webapi(
        accessor_property,
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "oncontextlost"),
        setter_data = v8str(scope, "oncontextlost"),
        enumerable
    )]
    oncontextlost: (),
    #[webapi(
        accessor_property,
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "oncontextrestored"),
        setter_data = v8str(scope, "oncontextrestored"),
        enumerable
    )]
    oncontextrestored: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "OffscreenCanvas.getContext")]
struct OffscreenCanvasGetContextArgs {
    #[webidl(required, converter = "enum")]
    kind: CanvasContextKind,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "ImageEncodeOptions")]
struct ImageEncodeOptions {
    #[webidl(converter = "unrestricted_double")]
    quality: Option<f64>,
    #[webidl(name = "type", default = "image/png".to_owned())]
    mime_type: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "OffscreenCanvas.convertToBlob")]
struct ConvertToBlobArgs {
    #[webidl(dictionary)]
    options: ImageEncodeOptions,
}

pub(super) fn install_offscreen_canvas_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    let prototype = template.prototype_template(scope);
    OffscreenCanvasPrototypeAccessorsDeclaration::initialize_prototype_template(scope, prototype);
}

fn offscreen_canvas_attribute_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        OFFSCREEN_CANVAS_ATTRIBUTE_SLOTS,
        "OffscreenCanvas attribute slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let value = get_private_value(scope, args.this(), slot)
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0) as u32;
    rv.set_uint32(value);
}

fn offscreen_canvas_attribute_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        OFFSCREEN_CANVAS_ATTRIBUTE_SLOTS,
        "OffscreenCanvas attribute slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let Some(name) = offscreen_canvas_attribute_name_for_slot(slot) else {
        rv.set_undefined();
        return;
    };
    let value = match webidl::convert::<webidl::EnforceRangeUnsignedLong>(
        scope,
        args.get(0),
        webidl::Context::member("OffscreenCanvas", name),
    ) {
        Ok(value) => value.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            rv.set_undefined();
            return;
        }
    };
    set_private_value(
        scope,
        args.this(),
        slot,
        v8::Number::new(scope, value as f64).into(),
    );
    reset_canvas_like_backing_store(scope, args.this());
    rv.set_undefined();
}

fn offscreen_canvas_attribute_name_for_slot(slot: &str) -> Option<&'static str> {
    match slot {
        OFFSCREEN_CANVAS_WIDTH_SLOT => Some("width"),
        OFFSCREEN_CANVAS_HEIGHT_SLOT => Some("height"),
        _ => None,
    }
}

pub(crate) fn offscreen_canvas_get_context_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    #[cfg(feature = "webgpu")]
    if get_private_value(scope, args.this(), super::super::webgpu::canvas::DETACHED).is_some() {
        webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            "OffscreenCanvas was transferred",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<OffscreenCanvasGetContextArgs>(scope, &args) else {
        return;
    };
    let kind = parsed.kind;
    #[cfg(feature = "webgl")]
    let Some(gl_settings) = super::webgl::options(scope, kind, args.get(1)) else {
        return;
    };
    let settings = if kind == CanvasContextKind::TwoD {
        let Some(settings) = moli_webapi::canvas_context_values::settings::parse_canvas_2d_settings(
            scope,
            args.get(1),
        ) else {
            return;
        };
        Some(settings)
    } else {
        None
    };
    if let Some(context) = get_private_value(scope, args.this(), OFFSCREEN_CANVAS_CONTEXT_SLOT) {
        let same_kind = get_private_value(scope, args.this(), OFFSCREEN_CANVAS_CONTEXT_KIND_SLOT)
            .and_then(|value| value.to_string(scope))
            .is_some_and(|value| value.to_rust_string_lossy(scope) == kind.label());
        if same_kind {
            rv.set(context);
        } else {
            rv.set_null();
        }
        return;
    }
    let realm = args
        .this()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, realm);
    let context = match kind {
        CanvasContextKind::TwoD => build_offscreen_canvas_rendering_context_2d_object(scope),
        CanvasContextKind::BitmapRenderer => {
            build_bitmap_renderer_context(scope, args.this(), args.get(1))
        }
        CanvasContextKind::WebGl => build_webgl_context_object(scope),
        CanvasContextKind::WebGl2 => build_webgl2_context_object(scope),
        CanvasContextKind::WebGpu => super::super::webgpu::canvas::build(scope, args.this()),
    };
    let Some(context) = context else {
        rv.set_null();
        return;
    };
    #[cfg(feature = "webgl")]
    if let Some(cfg) = gl_settings
        && !super::webgl::open(scope, args.this(), context, cfg)
    {
        rv.set_null();
        return;
    }
    // Reacquiring a context must retain its GL state, and an OffscreenCanvas
    // cannot switch context modes after the first successful acquisition.
    set_private_value(
        scope,
        args.this(),
        OFFSCREEN_CANVAS_CONTEXT_SLOT,
        context.into(),
    );
    let kind_label = v8str(scope, kind.label());
    set_private_value(
        scope,
        args.this(),
        OFFSCREEN_CANVAS_CONTEXT_KIND_SLOT,
        kind_label.into(),
    );
    if let Some(settings) = settings {
        settings.initialize(scope, context);
    }
    if kind != CanvasContextKind::BitmapRenderer {
        attach_canvas_like_context_object(scope, args.this(), context);
    }
    rv.set(context.into());
}

pub(crate) fn offscreen_canvas_convert_to_blob_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ConvertToBlobArgs>(scope, &args) else {
        return;
    };
    let canvas = instance.target();
    if matches!(
        canvas_like_dimensions(scope, canvas),
        Some((0, _)) | Some((_, 0))
    ) {
        super::super::throw_dom_exception_value(
            scope,
            "The canvas has no pixels.",
            "IndexSizeError",
        );
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    let promise = resolver.get_promise(scope);
    if !canvas_like_origin_clean(scope, canvas) {
        let error = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "Canvas is not origin-clean.",
            "SecurityError",
        );
        let _ = resolver.reject(scope, error);
        rv.set(promise.into());
        return;
    }
    let canvas_context = canvas
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let encode = CanvasBlobEncodeJob::new(
        canvas_like_pixels_copy(scope, canvas),
        &parsed.options.mime_type,
        parsed.options.quality,
    );
    if let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope) {
        let _ = unsafe { &mut *host_ptr }.queue_canvas_blob_promise_task(
            scope,
            canvas_context,
            resolver,
            encode,
        );
    } else {
        let _ =
            crate::worker::queue_worker_canvas_blob_task(scope, resolver, canvas_context, encode);
    }
    rv.set(promise.into());
}

/// `OffscreenCanvas.prototype.transferToImageBitmap()`: hands the current bitmap to a new
/// `ImageBitmap` and leaves the canvas with a transparent-black bitmap of the same size. The
/// rendering context and its state (transform, styles, ...) are kept, as the HTML Standard asks.
///
/// Moli's `ImageBitmap` carries only its dimensions today (see `createImageBitmap`), so the
/// returned object does too.
pub(crate) fn offscreen_canvas_transfer_to_image_bitmap_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    const PREFIX: &str = "Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas'";
    let canvas = args.this();
    if !canvas_like_has_context(scope, canvas) {
        webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            &format!(
                "{PREFIX}: Cannot transfer an ImageBitmap from an OffscreenCanvas with no context"
            ),
        );
        return;
    }
    #[cfg(feature = "webgl")]
    if let Some(gl) = super::webgl::for_canvas(scope, canvas) {
        if let Some((w, h)) = canvas_like_dimensions(scope, canvas)
            && w > 0
            && h > 0
            && let Some(data) = gl.pixels()
        {
            let store = v8::ArrayBuffer::new_backing_store_from_vec(data).make_shared();
            let buf = v8::ArrayBuffer::with_backing_store(scope, &store);
            if let Some(bitmap) =
                moli_webapi::image_bitmap::build_image_bitmap_from_rgba(scope, w, h, buf)
            {
                gl.reset(scope, canvas);
                rv.set(bitmap.into());
                return;
            }
        }
        webidl::throw_dom_exception(scope, "UnknownError", "Unable to snapshot the WebGL canvas");
        return;
    }
    #[cfg(feature = "webgpu")]
    if super::super::webgpu::canvas::active(scope, canvas) {
        if let Some((bytes, w, h)) = super::canvas_like_pixels_copy(scope, canvas)
            && let Some(data) = moli_v8_util::array_buffer_from_bytes(scope, bytes)
            && let Some(bitmap) =
                moli_webapi::image_bitmap::build_image_bitmap_from_rgba(scope, w, h, data)
        {
            super::super::webgpu::canvas::reset(scope, canvas);
            rv.set(bitmap.into());
        } else {
            webidl::throw_dom_exception(scope, "UnknownError", "WebGPU canvas readback failed");
        }
        return;
    }
    let bitmap = match canvas_like_dimensions(scope, canvas) {
        Some((width, height)) if width > 0 && height > 0 => {
            build_image_bitmap_object(scope, width, height)
        }
        _ => None,
    };
    if let Some(bitmap) = bitmap
        && with_canvas_like_pixels_mut(scope, canvas, true, |bytes, _width, _height| bytes.fill(0))
    {
        set_canvas_like_origin_clean(scope, canvas, true);
        rv.set(bitmap.into());
        return;
    }
    // Chromium reports a zero-sized or unallocatable canvas as UnknownError.
    webidl::throw_dom_exception(
        scope,
        "UnknownError",
        &format!("{PREFIX}: ImageBitmap construction failed"),
    );
}

const OFFSCREEN_CANVAS_ATTRIBUTE_SLOTS: &[&str] =
    &[OFFSCREEN_CANVAS_WIDTH_SLOT, OFFSCREEN_CANVAS_HEIGHT_SLOT];
