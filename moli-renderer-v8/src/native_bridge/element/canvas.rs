use crate::{
    context_bootstrap::{
        BitmapRendererSettings, Canvas2dSettings, CanvasContextKind,
        attach_canvas_like_context_object, build_bitmap_renderer_context,
        build_canvas_rendering_context_2d_object, build_offscreen_canvas_object,
        build_webgl_context_object, build_webgl2_context_object, canvas_like_to_data_url,
        parse_canvas_2d_settings,
    },
    dom::native::{Element, Node},
    util::{get_private_value, set_private_value, v8_string},
    webidl,
};

use super::super::node::{node_relevant_context, node_runtime_and_handle_from_object_or_detached};
use super::super::throw_dom_exception;
use super::set_reflected_attribute;

const CANVAS_CONTEXT_KIND_SLOT: &str = "__moliCanvasContextKind";
// A placeholder is an HTML canvas mode, never a context ID accepted by getContext.
const PLACEHOLDER_MODE: &str = "placeholder";
const CANVAS_CONTEXT_2D_SLOT: &str = "__moliCanvasContext2D";
const CANVAS_CONTEXT_BITMAP_RENDERER_SLOT: &str = "__moliCanvasContextBitmapRenderer";
const CANVAS_CONTEXT_WEBGL_SLOT: &str = "__moliCanvasContextWebGL";
const CANVAS_CONTEXT_WEBGL2_SLOT: &str = "__moliCanvasContextWebGL2";

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCanvasElement.getContext")]
struct HtmlCanvasGetContextArgs {
    #[webidl(required, converter = "dom_string")]
    context_id: String,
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
        CanvasContextKind::BitmapRenderer => CANVAS_CONTEXT_BITMAP_RENDERER_SLOT,
        CanvasContextKind::WebGl => CANVAS_CONTEXT_WEBGL_SLOT,
        CanvasContextKind::WebGl2 => CANVAS_CONTEXT_WEBGL2_SLOT,
        CanvasContextKind::WebGpu => "__moliCanvasContextWebGPU",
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
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Control of the canvas has been transferred to an OffscreenCanvas.",
        );
        return false;
    }
    true
}

fn build_canvas_context_for_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: CanvasContextKind,
    canvas: v8::Local<'s, v8::Object>,
    bitmap: Option<BitmapRendererSettings>,
    settings: Option<Canvas2dSettings>,
) -> Option<v8::Local<'s, v8::Value>> {
    match kind {
        CanvasContextKind::TwoD => {
            let settings = settings?;
            let context = build_canvas_rendering_context_2d_object(scope)?;
            settings.initialize(scope, context).map(Into::into)
        }
        CanvasContextKind::BitmapRenderer => {
            build_bitmap_renderer_context(scope, canvas, bitmap?).map(Into::into)
        }
        CanvasContextKind::WebGl => build_webgl_context_object(scope).map(Into::into),
        CanvasContextKind::WebGl2 => build_webgl2_context_object(scope).map(Into::into),
        CanvasContextKind::WebGpu => {
            crate::context_bootstrap::webgpu::canvas::build(scope, canvas).map(Into::into)
        }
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
    let mut settings = None;
    let mut bitmap = None;
    // Even when reusing a 2D context, object options can run getters or throw.
    let options = args.get(1);
    if matches!(mode.as_deref(), None | Some(PLACEHOLDER_MODE))
        || (kind == Some(CanvasContextKind::TwoD) && options.is_object())
    {
        // Option getters can transfer the canvas or acquire a context. Check
        // the resulting mode before creating a context or modifying the bitmap.
        match kind {
            Some(CanvasContextKind::TwoD) => {
                settings = parse_canvas_2d_settings(scope, options);
                if settings.is_none() {
                    return;
                }
            }
            Some(CanvasContextKind::BitmapRenderer) => {
                bitmap = BitmapRendererSettings::parse(scope, options);
                if bitmap.is_none() {
                    return;
                }
            }
            _ => {}
        }
        if mode.is_none() && options.is_object() {
            mode = canvas_context_mode(scope, canvas);
        }
    }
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
    let Some(value) = build_canvas_context_for_kind(target_scope, kind, canvas, bitmap, settings)
    else {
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
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The canvas already has a rendering context or has been transferred.",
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
    let inherited_rtl =
        moli_selector::html_directionality(dom, handle) == moli_selector::CssDirection::Rtl;
    let Some(offscreen) = build_offscreen_canvas_object(scope, width, height, inherited_rtl) else {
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
    let Some(parsed) = webidl::parse_args::<CanvasToDataUrlArgs>(scope, &args) else {
        return;
    };
    let Ok((_runtime_ptr, _handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, instance.target())
    else {
        rv.set(v8::undefined(scope).into());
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
