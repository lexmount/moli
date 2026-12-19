use crate::{
    context_bootstrap::{
        Canvas2dSettings, CanvasContextKind, attach_canvas_like_context_object,
        build_bitmap_renderer_context, build_canvas_rendering_context_2d_object,
        build_offscreen_canvas_object, build_webgl_context_object, build_webgl2_context_object,
        canvas_like_to_data_url, parse_canvas_2d_settings,
    },
    dom::native::{Element, Node},
    util::{get_private_value, set_private_value, v8_string},
    webidl,
};

use super::super::node::{node_relevant_context, node_runtime_and_handle_from_object_or_detached};
use super::{reflected_attribute, set_reflected_attribute};

const CANVAS_CONTEXT_KIND_SLOT: &str = "__moliCanvasContextKind";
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
        CanvasContextKind::WebGpu => return None,
    })
}

fn build_canvas_context_for_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: CanvasContextKind,
    canvas: v8::Local<'s, v8::Object>,
    options: v8::Local<'s, v8::Value>,
    settings: Option<Canvas2dSettings>,
) -> Option<v8::Local<'s, v8::Value>> {
    match kind {
        CanvasContextKind::TwoD => {
            let settings = settings?;
            let context = build_canvas_rendering_context_2d_object(scope)?;
            settings.initialize(scope, context).map(Into::into)
        }
        CanvasContextKind::BitmapRenderer => {
            build_bitmap_renderer_context(scope, canvas, options).map(Into::into)
        }
        CanvasContextKind::WebGl => build_webgl_context_object(scope).map(Into::into),
        CanvasContextKind::WebGl2 => build_webgl2_context_object(scope).map(Into::into),
        CanvasContextKind::WebGpu => None,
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
    let value = reflected_attribute(unsafe { &*runtime_ptr }, handle, name);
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
    let canvas = args.this();
    if let Some(existing_kind) = get_private_value(scope, canvas, CANVAS_CONTEXT_KIND_SLOT)
        .and_then(|value| value.to_string(scope))
        .and_then(|value| CanvasContextKind::parse(&value.to_rust_string_lossy(scope)))
    {
        if existing_kind != kind {
            rv.set_null();
            return;
        }
        if let Some(existing) = get_private_value(scope, canvas, slot) {
            rv.set(existing);
            return;
        }
    }

    let settings = if kind == CanvasContextKind::TwoD {
        let Some(settings) = parse_canvas_2d_settings(scope, args.get(1)) else {
            return;
        };
        Some(settings)
    } else {
        None
    };
    let relevant_context =
        node_relevant_context(scope, canvas).unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    let Some(value) =
        build_canvas_context_for_kind(target_scope, kind, canvas, args.get(1), settings)
    else {
        rv.set_null();
        return;
    };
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
    if matches!(
        kind,
        CanvasContextKind::TwoD | CanvasContextKind::WebGl | CanvasContextKind::WebGl2
    ) && let Ok(context) = v8::Local::<v8::Object>::try_from(value)
    {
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
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let (width, height) = dom
        .node(handle)
        .and_then(Node::as_element)
        .map_or((300, 150), canvas_dimensions);
    let inherited_rtl =
        moli_selector::html_directionality(dom, handle) == moli_selector::CssDirection::Rtl;
    let value = build_offscreen_canvas_object(scope, width, height, inherited_rtl)
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(value);
}

pub(crate) fn canvas_to_data_url_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasToDataUrlArgs>(scope, &args) else {
        return;
    };
    let Ok((_runtime_ptr, _handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set(v8::undefined(scope).into());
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
