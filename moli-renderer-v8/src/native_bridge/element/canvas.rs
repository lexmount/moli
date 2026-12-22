use crate::{
    context_bootstrap::{
        CanvasContextKind, attach_canvas_like_context_object,
        build_canvas_rendering_context_2d_object, build_offscreen_canvas_object,
        build_webgl_context_object, build_webgl2_context_object, canvas_like_to_blob,
        canvas_like_to_data_url,
    },
    dom::native::{Element, Node},
    util::{get_own_static_property, object_own_static_string_property, v8_string, v8str},
    v8_traced_webidl_callback::V8TracedWebIdlCallbackFunction,
    webidl,
    webidl_callback_execution::PreparedWebIdlCallbackExecution,
};

use super::super::node::{node_relevant_context, node_runtime_and_handle_from_object_or_detached};
use super::set_reflected_attribute;

const CANVAS_CONTEXT_KIND_SLOT: &str = "__moliCanvasContextKind";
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
        #[cfg(feature = "webgpu")]
        CanvasContextKind::WebGpu => "__moliCanvasContextWebGPU",
        #[cfg(not(feature = "webgpu"))]
        CanvasContextKind::WebGpu => return None,
        CanvasContextKind::BitmapRenderer => return None,
    })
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
    #[cfg(feature = "webgpu")]
    if crate::context_bootstrap::webgpu::canvas::is_placeholder(scope, canvas) {
        moli_webapi::dom_exception::throw_dom_exception_value(
            scope,
            "Cannot resize an HTML canvas after transfer",
            "InvalidStateError",
        );
        return false;
    }
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, canvas)
    else {
        return false;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, name, &converted.to_string());
    true
}

pub(crate) fn canvas_dimension_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    default: u32,
) -> u32 {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return default;
    };
    let value = (unsafe { &*runtime_ptr })
        .dom_host()
        .get_attribute(handle, name);
    parse_canvas_dimension(value.as_deref(), default)
}

pub(crate) fn canvas_dimensions(element: &Element) -> (u32, u32) {
    (
        parse_canvas_dimension(element.attribute("width"), 300),
        parse_canvas_dimension(element.attribute("height"), 150),
    )
}

fn parse_canvas_dimension(value: Option<&str>, default: u32) -> u32 {
    value
        .and_then(parse_unsigned_long_prefix)
        .filter(|value| *value <= i32::MAX as u32)
        .unwrap_or(default)
}

fn parse_unsigned_long_prefix(value: &str) -> Option<u32> {
    let value = value.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let (value, negative) = if let Some(value) = value.strip_prefix('+') {
        (value, false)
    } else if let Some(value) = value.strip_prefix('-') {
        (value, true)
    } else {
        (value, false)
    };
    let digits = value
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>();
    if digits.is_empty() {
        return None;
    }
    let value = digits.parse::<u32>().ok()?;
    if negative && value != 0 {
        return None;
    }
    Some(value)
}

pub(crate) fn canvas_get_context_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    #[cfg(feature = "webgpu")]
    if crate::context_bootstrap::webgpu::canvas::is_placeholder(scope, args.this()) {
        webidl::throw_dom_exception(scope, "InvalidStateError", "Canvas control was transferred");
        return;
    }
    let Some(parsed) = webidl::parse_args::<HtmlCanvasGetContextArgs>(scope, &args) else {
        return;
    };
    let Some(kind) = CanvasContextKind::parse(&parsed.context_id) else {
        rv.set_null();
        return;
    };
    let Some(slot) = canvas_context_slot(kind) else {
        rv.set_null();
        return;
    };
    #[cfg(feature = "webgl")]
    let Some(gl_settings) =
        crate::context_bootstrap::native_webgl::options(scope, kind, args.get(1))
    else {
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
    let canvas = args.this();
    if let Some(existing_kind) =
        object_own_static_string_property(scope, canvas, CANVAS_CONTEXT_KIND_SLOT)
            .and_then(|value| CanvasContextKind::parse(&value))
    {
        if existing_kind != kind {
            rv.set_null();
            return;
        }
        if let Some(existing) = get_own_static_property(scope, canvas, slot) {
            rv.set(existing);
            return;
        }
    }

    let relevant_context =
        node_relevant_context(scope, canvas).unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    #[cfg(feature = "webgpu")]
    let context = if kind == CanvasContextKind::WebGpu {
        crate::context_bootstrap::webgpu::canvas::build(target_scope, canvas).map(Into::into)
    } else {
        build_canvas_context_for_kind(target_scope, kind)
    };
    #[cfg(not(feature = "webgpu"))]
    let context = build_canvas_context_for_kind(target_scope, kind);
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
    let _ = canvas.define_own_property(
        target_scope,
        v8str(target_scope, CANVAS_CONTEXT_KIND_SLOT).into(),
        kind_value.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
    let _ = canvas.define_own_property(
        target_scope,
        v8str(target_scope, slot).into(),
        value,
        v8::PropertyAttribute::DONT_ENUM,
    );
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
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let (width, height) = (unsafe { &*runtime_ptr })
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .map_or((300, 150), canvas_dimensions);
    #[cfg(feature = "webgpu")]
    {
        use crate::context_bootstrap::webgpu::canvas;
        if canvas::is_placeholder(scope, args.this())
            || crate::context_bootstrap::canvas::canvas_like_has_context(scope, args.this())
        {
            webidl::throw_dom_exception(
                scope,
                "InvalidStateError",
                "Canvas already has a context or has been transferred",
            );
            return;
        }
        let Some(offscreen) = build_offscreen_canvas_object(scope, width, height) else {
            return;
        };
        let Some(surface) = canvas::Surface::for_placeholder(scope, handle) else {
            return;
        };
        unsafe { &mut *runtime_ptr }.register_gpu_canvas(handle, surface.clone());
        canvas::attach_placeholder(scope, args.this(), surface.clone());
        canvas::attach_placeholder(scope, offscreen, surface);
        rv.set(offscreen.into());
    }
    #[cfg(not(feature = "webgpu"))]
    {
        let value = build_offscreen_canvas_object(scope, width, height)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into());
        rv.set(value);
    }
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
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((_runtime_ptr, _handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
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
    let Some(data_url) = canvas_like_to_data_url(scope, args.this(), &parsed.mime_type, quality)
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
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let canvas = args.this();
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
