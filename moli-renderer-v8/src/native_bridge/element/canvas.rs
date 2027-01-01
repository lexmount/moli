use crate::{
    context_bootstrap::{
        CanvasContextKind, attach_canvas_like_context_object,
        build_canvas_rendering_context_2d_object, build_offscreen_canvas_object,
        build_webgl_context_object, build_webgl2_context_object, canvas_like_to_blob,
        canvas_like_to_data_url,
    },
    dom::native::{Element, Node},
    util::{get_private_value, set_private_value, v8_string},
    v8_traced_webidl_callback::V8TracedWebIdlCallbackFunction,
    webidl,
    webidl_callback_execution::PreparedWebIdlCallbackExecution,
};

use super::super::node::{node_relevant_context, node_runtime_and_handle_from_object_or_detached};
use super::set_reflected_attribute;

const CANVAS_CONTEXT_KIND_SLOT: &str = "__moliCanvasContextKind";
const PLACEHOLDER_MODE: &str = "placeholder";
const CANVAS_CONTEXT_2D_SLOT: &str = "__moliCanvasContext2D";
const CANVAS_CONTEXT_WEBGL_SLOT: &str = "__moliCanvasContextWebGL";
const CANVAS_CONTEXT_WEBGL2_SLOT: &str = "__moliCanvasContextWebGL2";

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCanvasElement.getContext")]
struct HtmlCanvasGetContextArgs {
    #[webidl(required, converter = "dom_string")]
    context_id: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCanvasElement.toBlob")]
struct HtmlCanvasToBlobArgs {
    #[webidl(required, converter = "callback_function")]
    callback: webidl::WebIdlCallbackFunction,
    #[webidl(converter = "dom_string", default = "image/png".to_owned())]
    mime_type: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCanvasElement.toDataURL")]
struct CanvasToDataUrlArgs {
    #[webidl(converter = "dom_string", default = "image/png".to_owned())]
    mime_type: String,
}

fn canvas_context_slot(kind: CanvasContextKind) -> Option<&'static str> {
    Some(match kind {
        CanvasContextKind::TwoD => CANVAS_CONTEXT_2D_SLOT,
        CanvasContextKind::WebGl => CANVAS_CONTEXT_WEBGL_SLOT,
        CanvasContextKind::WebGl2 => CANVAS_CONTEXT_WEBGL2_SLOT,
        CanvasContextKind::WebGpu => "__moliCanvasContextWebGPU",
        CanvasContextKind::BitmapRenderer => return None,
    })
}

fn canvas_context_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<String> {
    get_private_value(scope, canvas, CANVAS_CONTEXT_KIND_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

fn require_canvas_control(scope: &mut v8::PinScope<'_, '_>, mode: Option<&str>) -> bool {
    if mode == Some(PLACEHOLDER_MODE) {
        webidl::throw_dom_exception(scope, "InvalidStateError", "Canvas control was transferred");
        return false;
    }
    true
}

fn build_canvas_context_for_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: CanvasContextKind,
) -> Option<v8::Local<'s, v8::Value>> {
    match kind {
        CanvasContextKind::TwoD => build_canvas_rendering_context_2d_object(scope).map(Into::into),
        CanvasContextKind::WebGl => build_webgl_context_object(scope).map(Into::into),
        CanvasContextKind::WebGl2 => build_webgl2_context_object(scope).map(Into::into),
        CanvasContextKind::BitmapRenderer | CanvasContextKind::WebGpu => None,
    }
}

pub(crate) fn html_canvas_width_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(canvas_dimension_value(scope, args.this(), "width", 300));
}

pub(crate) fn html_canvas_width_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let canvas = args.this();
    let _ = set_canvas_dimension_attribute(
        scope,
        canvas,
        "width",
        args.get(0),
        "HTMLCanvasElement",
        "width",
        300,
    );
    rv.set_undefined();
}

pub(crate) fn html_canvas_height_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(canvas_dimension_value(scope, args.this(), "height", 150));
}

pub(crate) fn html_canvas_height_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let canvas = args.this();
    let _ = set_canvas_dimension_attribute(
        scope,
        canvas,
        "height",
        args.get(0),
        "HTMLCanvasElement",
        "height",
        150,
    );
    rv.set_undefined();
}

fn set_canvas_dimension_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    name: &str,
    value: v8::Local<'s, v8::Value>,
    owner: &'static str,
    property: &'static str,
    default_value: u32,
) -> bool {
    let converted = match webidl::convert::<webidl::UnsignedLong>(
        scope,
        value,
        webidl::Context::member(owner, property),
    ) {
        Ok(value) if value.0 <= i32::MAX as u32 => value.0,
        Ok(_) => default_value,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return false;
        }
    };
    let mode = canvas_context_mode(scope, canvas);
    if !require_canvas_control(scope, mode.as_deref()) {
        return false;
    }
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, canvas)
    else {
        return false;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, name, &converted.to_string());
    true
}

fn canvas_dimension_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    default: u32,
) -> u32 {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return default;
    };
    let value = unsafe { &*runtime_ptr }
        .dom_host()
        .dom()
        .element(handle)
        .and_then(|element| element.attribute(name));
    parse_canvas_dimension(value, default)
}

pub(crate) fn canvas_dimensions(element: &Element) -> (u32, u32) {
    (
        parse_canvas_dimension(element.attribute("width"), 300),
        parse_canvas_dimension(element.attribute("height"), 150),
    )
}

fn parse_canvas_dimension(value: Option<&str>, default: u32) -> u32 {
    value
        .and_then(crate::dom::forms::parse_html_integer_prefix)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(default)
}

pub(crate) fn canvas_get_context_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<HtmlCanvasGetContextArgs>(scope, &args) else {
        return;
    };
    let canvas = args.this();
    let kind = CanvasContextKind::parse(&parsed.context_id);
    #[cfg(feature = "webgl")]
    let gl_settings = if let Some(kind) = kind {
        let Some(settings) =
            crate::context_bootstrap::native_webgl::options(scope, kind, args.get(1))
        else {
            return;
        };
        settings
    } else {
        None
    };
    let mut mode = canvas_context_mode(scope, canvas);
    // Even when reusing a context, object options can run getters or throw.
    let options = args.get(1);
    let settings = if kind == Some(CanvasContextKind::TwoD)
        && (mode.is_none() || options.is_object())
    {
        let Some(settings) =
            moli_webapi::canvas_context_values::settings::parse_canvas_2d_settings(scope, options)
        else {
            return;
        };
        // Parsing a dictionary can run script that acquires or transfers the canvas.
        if mode.is_none() && options.is_object() {
            mode = canvas_context_mode(scope, canvas);
        }
        Some(settings)
    } else {
        None
    };
    if !require_canvas_control(scope, mode.as_deref()) {
        return;
    }
    let Some(kind) = kind else {
        rv.set_null();
        return;
    };
    let Some(slot) = canvas_context_slot(kind) else {
        rv.set_null();
        return;
    };
    if let Some(existing_kind) = mode {
        if existing_kind == kind.label()
            && let Some(existing) = get_private_value(scope, canvas, slot)
        {
            rv.set(existing);
        } else {
            rv.set_null();
        }
        return;
    }

    let relevant_context =
        node_relevant_context(scope, canvas).unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    let context = if kind == CanvasContextKind::WebGpu {
        crate::context_bootstrap::webgpu::canvas::build(target_scope, canvas).map(Into::into)
    } else {
        build_canvas_context_for_kind(target_scope, kind)
    };
    let Some(value) = context else {
        rv.set_null();
        return;
    };
    #[cfg(feature = "webgl")]
    if let Some(cfg) = gl_settings
        && !crate::context_bootstrap::native_webgl::open(
            target_scope,
            canvas,
            value.try_cast().expect("context"),
            cfg,
        )
    {
        rv.set_null();
        return;
    }
    let Some(kind_value) = v8_string(target_scope, kind.label()) else {
        rv.set_null();
        return;
    };
    set_private_value(
        target_scope,
        canvas,
        CANVAS_CONTEXT_KIND_SLOT,
        kind_value.into(),
    );
    set_private_value(target_scope, canvas, slot, value);
    if let Ok(context) = v8::Local::<v8::Object>::try_from(value) {
        if let Some(settings) = settings {
            settings.initialize(target_scope, context);
        }
        attach_canvas_like_context_object(target_scope, canvas, context);
    }
    rv.set(value);
}

pub(crate) fn canvas_transfer_control_to_offscreen_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let canvas = args.this();
    if get_private_value(scope, canvas, CANVAS_CONTEXT_KIND_SLOT).is_some() {
        webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            "Canvas already has a context or was transferred",
        );
        return;
    }
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, canvas)
    else {
        rv.set_null();
        return;
    };
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let (width, height) = dom
        .node(handle)
        .and_then(Node::as_element)
        .map_or((300, 150), canvas_dimensions);
    let Some(offscreen) = build_offscreen_canvas_object(scope, width, height) else {
        rv.set_null();
        return;
    };
    #[cfg(feature = "webgpu")]
    {
        use crate::context_bootstrap::webgpu::canvas;
        let Some(surface) = canvas::Surface::for_placeholder(scope, handle) else {
            return;
        };
        unsafe { &mut *runtime_ptr }.register_gpu_canvas(handle, surface.clone());
        canvas::attach_placeholder(scope, canvas, surface.clone());
        canvas::attach_placeholder(scope, offscreen, surface);
    }
    let mode = crate::util::v8str(scope, PLACEHOLDER_MODE);
    set_private_value(scope, canvas, CANVAS_CONTEXT_KIND_SLOT, mode.into());
    rv.set(offscreen.into());
}

#[cfg(feature = "webgpu")]
pub(crate) fn display_canvas_placeholder(
    scope: &mut v8::PinScope<'_, '_>,
    handle: crate::document_runtime::DomHandle,
) -> Option<()> {
    // Delivery runs on the Window that originally transferred the canvas.
    // The host removes the surface when the document is retired.
    let host = crate::util::context_host_ptr_from_global_bridge(scope)?;
    let surface = unsafe { &*host }.canvas_surface(handle)?;
    let (width, height) = surface.display(scope)?;
    let (old_width, old_height) =
        canvas_dimensions(unsafe { &*host }.dom_host().node(handle)?.as_element()?);
    if width != old_width {
        set_reflected_attribute(scope, host, handle, "width", &width.to_string());
    }
    if height != old_height {
        set_reflected_attribute(scope, host, handle, "height", &height.to_string());
    }
    Some(())
}

pub(crate) fn canvas_to_data_url_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((_runtime_ptr, _handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, instance.target())
    else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    let Some(parsed) = webidl::parse_args::<CanvasToDataUrlArgs>(scope, &args) else {
        return;
    };
    let quality = v8::Local::<v8::Number>::try_from(args.get(1))
        .ok()
        .map(|quality| quality.value());
    let Some(data_url) =
        canvas_like_to_data_url(scope, instance.target(), &parsed.mime_type, quality)
    else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    if let Some(value) = v8_string(scope, &data_url) {
        rv.set(value.into());
    } else {
        rv.set(v8::undefined(scope).into());
    }
}

pub(crate) fn canvas_to_blob_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let canvas = instance.target();
    let Ok((host_ptr, _)) = node_runtime_and_handle_from_object_or_detached(scope, canvas) else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<HtmlCanvasToBlobArgs>(scope, &args) else {
        return;
    };
    let quality = v8::Local::<v8::Number>::try_from(args.get(2))
        .ok()
        .map(|quality| quality.value());
    let callback = V8TracedWebIdlCallbackFunction::new(scope, parsed.callback).into_object();
    let context =
        node_relevant_context(scope, canvas).unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(blob) = canvas_like_to_blob(scope, canvas, &parsed.mime_type, quality) else {
        return;
    };
    let data = v8::Array::new_with_elements(scope, &[callback.into(), blob]);
    if let Some(task) = v8::Function::builder(deliver_canvas_blob)
        .data(data.into())
        .build(scope)
    {
        unsafe { &mut *host_ptr }.queue_internal_task(scope, task);
    }
}

fn deliver_canvas_blob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let data = v8::Local::<v8::Array>::try_from(args.data()).expect("canvas blob callback data");
    let carrier = data
        .get_index(scope, 0)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .expect("canvas blob callback carrier");
    let blob = data.get_index(scope, 1).expect("canvas blob result");
    if let Some(callback) = PreparedWebIdlCallbackExecution::from_traced(scope, carrier) {
        let receiver = v8::undefined(scope);
        callback.invoke_and_report(
            scope,
            "toblob",
            "HTMLCanvasElement.toBlob callback",
            receiver.into(),
            &[blob],
        );
    }
}
