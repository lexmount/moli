use super::backing_store::{
    attach_canvas_like_context_object, canvas_image_snapshot, canvas_like_dimensions,
    reset_canvas_like_backing_store, transfer_canvas_bitmap,
};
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
use moli_webapi::canvas_context_values::{
    OFFSCREEN_CANVAS_DETACHED_SLOT, build_offscreen_canvas_rendering_context_2d_object,
};
use moli_webapi::webgl::{build_webgl_context_object, build_webgl2_context_object};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, web_api_object_target};

const OFFSCREEN_CANVAS_CONTEXT_SLOT: &str = "__moliOffscreenCanvasContext";
const OFFSCREEN_CANVAS_CONTEXT_KIND_SLOT: &str = "__moliOffscreenCanvasContextKind";

mod structured_clone;
pub(crate) use structured_clone::{OffscreenCanvasTransferPayload, transfer_offscreen_canvas};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OffscreenCanvas, signature)]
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

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OffscreenCanvas, enumerable)]
struct OffscreenCanvasTransferDeclaration {
    #[webapi(method, resolved_callback = transfer_to_image_bitmap)]
    transfer_to_image_bitmap: (),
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
    OffscreenCanvasTransferDeclaration::initialize_prototype_template(scope, prototype);
}

fn transfer_to_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let canvas = instance.target();
    if get_private_value(scope, canvas, OFFSCREEN_CANVAS_CONTEXT_SLOT).is_none() {
        super::super::throw_dom_exception_value(
            scope,
            "Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': Cannot transfer an ImageBitmap from an OffscreenCanvas with no context",
            "InvalidStateError",
        );
        return;
    }
    if !super::layers::require_closed(scope, canvas) {
        return;
    }
    const ALLOCATION_ERROR: &str = "Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': ImageBitmap construction failed";
    if !canvas_like_dimensions(scope, canvas).is_some_and(|(width, height)| width > 0 && height > 0)
    {
        super::super::throw_dom_exception_value(scope, ALLOCATION_ERROR, "UnknownError");
        return;
    }
    let realm = canvas
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let bitmap = {
        let scope = &mut v8::ContextScope::new(scope, realm);
        transfer_canvas_bitmap(scope, canvas)
    };
    match bitmap {
        Some(bitmap) => rv.set(bitmap.into()),
        None => super::super::throw_dom_exception_value(scope, ALLOCATION_ERROR, "UnknownError"),
    }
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
    let Some(canvas) = web_api_object_target(scope, args.this()) else {
        return;
    };
    let value = get_private_value(scope, canvas, slot)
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
    let Some(canvas) = web_api_object_target(scope, args.this()) else {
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
        canvas,
        slot,
        v8::Number::new(scope, value as f64).into(),
    );
    reset_canvas_like_backing_store(scope, canvas);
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
    let Some(parsed) = webidl::parse_args::<OffscreenCanvasGetContextArgs>(scope, &args) else {
        return;
    };
    let Some(canvas) = web_api_object_target(scope, args.this()) else {
        return;
    };
    if offscreen_canvas_is_detached(scope, canvas) {
        super::super::throw_dom_exception_value(
            scope,
            "The OffscreenCanvas is detached.",
            "InvalidStateError",
        );
        return;
    }
    let kind = parsed.kind;
    #[cfg(feature = "webgl")]
    let Some(gl_settings) = super::webgl::options(scope, kind, args.get(1)) else {
        return;
    };
    if let Some(context) = get_private_value(scope, canvas, OFFSCREEN_CANVAS_CONTEXT_SLOT) {
        let same_kind = get_private_value(scope, canvas, OFFSCREEN_CANVAS_CONTEXT_KIND_SLOT)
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
        CanvasContextKind::TwoD => {
            let Some(settings) = parse_canvas_2d_settings(scope, args.get(1)) else {
                return;
            };
            build_offscreen_canvas_rendering_context_2d_object(scope)
                .and_then(|context| settings.initialize(scope, context))
        }
        CanvasContextKind::BitmapRenderer => BitmapRendererSettings::parse(scope, args.get(1))
            .and_then(|settings| build_bitmap_renderer_context(scope, canvas, settings)),
        CanvasContextKind::WebGl => build_webgl_context_object(scope),
        CanvasContextKind::WebGl2 => build_webgl2_context_object(scope),
        CanvasContextKind::WebGpu => super::super::webgpu::canvas::build(scope, canvas),
    };
    let Some(context) = context else {
        rv.set_null();
        return;
    };
    #[cfg(feature = "webgl")]
    if let Some(cfg) = gl_settings
        && !super::webgl::open(scope, canvas, context, cfg)
    {
        rv.set_null();
        return;
    }
    // Reacquiring a context must retain its GL state, and an OffscreenCanvas
    // cannot switch context modes after the first successful acquisition.
    set_private_value(scope, canvas, OFFSCREEN_CANVAS_CONTEXT_SLOT, context.into());
    let kind_label = v8str(scope, kind.label());
    set_private_value(
        scope,
        canvas,
        OFFSCREEN_CANVAS_CONTEXT_KIND_SLOT,
        kind_label.into(),
    );
    if kind != CanvasContextKind::BitmapRenderer {
        attach_canvas_like_context_object(scope, canvas, context);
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
    if offscreen_canvas_is_detached(scope, canvas) {
        super::super::throw_dom_exception_value(
            scope,
            "The OffscreenCanvas is detached.",
            "InvalidStateError",
        );
        return;
    }
    let invalid = if super::layers::canvas_has_layers(scope, canvas) {
        Some((super::layers::OPEN_LAYER_ERROR, "InvalidStateError"))
    } else if !super::backing_store::canvas_origin_clean(scope, canvas) {
        Some(("The canvas bitmap is not origin-clean", "SecurityError"))
    } else {
        None
    };
    if let Some((message, name)) = invalid {
        if let Some(resolver) = v8::PromiseResolver::new(scope) {
            let error = super::super::new_dom_exception_value(scope, message, name);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
            rv.set(resolver.get_promise(scope).into());
        }
        return;
    }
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
    let canvas_context = canvas
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let encode = CanvasBlobEncodeJob::new(
        canvas_image_snapshot(scope, canvas),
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

const OFFSCREEN_CANVAS_ATTRIBUTE_SLOTS: &[&str] =
    &[OFFSCREEN_CANVAS_WIDTH_SLOT, OFFSCREEN_CANVAS_HEIGHT_SLOT];

pub(super) fn offscreen_canvas_is_detached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    let canvas = web_api_object_target(scope, canvas).unwrap_or(canvas);
    get_private_value(scope, canvas, OFFSCREEN_CANVAS_DETACHED_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
}
