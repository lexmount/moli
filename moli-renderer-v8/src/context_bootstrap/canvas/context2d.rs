use cssparser::color::clamp_unit_f32;
use moli_webapi::canvas_context_values::ImageSmoothingQuality;

use super::backing_store::{
    canvas_like_dimensions, canvas_like_origin_clean, canvas_like_pixels, canvas_like_pixels_copy,
    canvas_owner_from_context, with_canvas_like_pixels_mut,
};
use super::color::{canvas_srgb_components, serialize_canvas_color};
use super::helpers::canvas_unrestricted_double_arg;
use super::path2d::path_2d_object;
use super::state::{
    CanvasStyle, StyleSlot, TextAlign, canvas_path_state, canvas_style, canvas_text_align,
    canvas_text_baseline, set_canvas_text_align, set_canvas_text_baseline,
};
use super::*;
use crate::context_bootstrap::image_data::{
    build_image_data_object, build_image_data_object_with_bytes, image_data_bytes_from_object,
    image_data_dimensions_from_object,
};
use crate::native_bridge::{CanvasImageSize, element::image_selected_source};
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use crate::webidl;
use crate::webidl::dom_string_property_value as canvas_context_dom_string_value;
use moli_canvas::{
    CompositeOperation, DEFAULT_FONT, DrawImageBlit, ScaleFilter, TextBaseline,
    blit_draw_image_composited, blit_image_data, byte_len, clear_transformed_rect,
    composite_rgba8_over, decode_raster_data_url, draw_text_composited, extract_image_data,
    measure_text_vertical_bounds, measure_text_width,
};
use moli_layout::{
    PaintBrush, PaintColor, PaintFillRule, PaintFragment, PaintLineCap, PaintLineJoin, PaintShape,
    PaintSnapshot, PaintStroke, PaintTransform2D, PaintViewport,
};
use moli_webapi::text_metrics::CanvasTextMetricsDeclaration;

const DEFAULT_IMAGE_SMOOTHING_QUALITY: &str = "low";
const CANVAS_CONTEXT_LINE_DASH_SLOT: &str = "__moliCanvasContextLineDash";

pub(super) fn reset_canvas_context_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    super::helpers::init_canvas_like_context_object(scope, context);
    let dash = v8::Array::new(scope, 0);
    set_private_value(scope, context, CANVAS_CONTEXT_LINE_DASH_SLOT, dash.into());
    super::state::reset_canvas_state(scope, context);
}

macro_rules! canvas_rect_declaration {
    ($name:ident, $interface:path) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = $interface, enumerable)]
        struct $name {
            #[webapi(method = "fillRect", length = 4, callback = canvas_context_fill_rect_callback)]
            fill_rect: (),
            #[webapi(method = "clearRect", length = 4, callback = canvas_context_clear_rect_callback)]
            clear_rect: (),
        }
    };
}

canvas_rect_declaration!(
    CanvasRectDeclaration,
    web_api_interfaces::CanvasRenderingContext2D
);
canvas_rect_declaration!(
    OffscreenCanvasRectDeclaration,
    web_api_interfaces::OffscreenCanvasRenderingContext2D
);

pub(crate) fn install_canvas_rect_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface: &str,
) {
    match interface {
        "CanvasRenderingContext2D" => {
            CanvasRectDeclaration::initialize_prototype_template(scope, prototype);
        }
        "OffscreenCanvasRenderingContext2D" => {
            OffscreenCanvasRectDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => unreachable!("only Canvas 2D contexts have rectangle bindings"),
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createLinearGradient")]
struct CanvasContextLinearGradientArgs {
    #[webidl(required, converter = "double")]
    _x0: f64,
    #[webidl(required, converter = "double")]
    _y0: f64,
    #[webidl(required, converter = "double")]
    _x1: f64,
    #[webidl(required, converter = "double")]
    _y1: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.fillText")]
struct CanvasContextFillTextArgs {
    #[webidl(required)]
    text: String,
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(name = "maxWidth")]
    max_width: Option<f64>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.strokeText")]
struct CanvasContextStrokeTextArgs {
    #[webidl(required)]
    text: String,
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(name = "maxWidth")]
    max_width: Option<f64>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.measureText")]
struct CanvasContextMeasureTextArgs {
    #[webidl(required)]
    text: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createImageData")]
struct CanvasContextCreateImageDataSourceArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::ImageData)]
    source: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createImageData")]
struct CanvasContextCreateImageDataSizeArgs {
    #[webidl(required, converter = "enforce_range_long")]
    sw: i32,
    #[webidl(required, converter = "enforce_range_long")]
    sh: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.getImageData")]
struct CanvasContextGetImageDataArgs {
    #[webidl(required, converter = "enforce_range_long")]
    sx: i32,
    #[webidl(required, converter = "enforce_range_long")]
    sy: i32,
    #[webidl(required, converter = "enforce_range_long")]
    sw: i32,
    #[webidl(required, converter = "enforce_range_long")]
    sh: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.putImageData")]
struct CanvasContextPutImageDataArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::ImageData)]
    image_data: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "enforce_range_long")]
    dx: i32,
    #[webidl(required, converter = "enforce_range_long")]
    dy: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.putImageData")]
struct CanvasContextPutImageDataDirtyArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::ImageData)]
    image_data: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "enforce_range_long")]
    dx: i32,
    #[webidl(required, converter = "enforce_range_long")]
    dy: i32,
    #[webidl(required, converter = "enforce_range_long", name = "dirtyX")]
    dirty_x: i32,
    #[webidl(required, converter = "enforce_range_long", name = "dirtyY")]
    dirty_y: i32,
    #[webidl(required, converter = "enforce_range_long", name = "dirtyWidth")]
    dirty_width: i32,
    #[webidl(required, converter = "enforce_range_long", name = "dirtyHeight")]
    dirty_height: i32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.moveTo")]
struct CanvasContextMoveToArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.lineTo")]
struct CanvasContextLineToArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.quadraticCurveTo")]
struct CanvasContextQuadraticCurveToArgs {
    #[webidl(required)]
    cpx: f64,
    #[webidl(required)]
    cpy: f64,
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.bezierCurveTo")]
struct CanvasContextBezierCurveToArgs {
    #[webidl(required)]
    cp1x: f64,
    #[webidl(required)]
    cp1y: f64,
    #[webidl(required)]
    cp2x: f64,
    #[webidl(required)]
    cp2y: f64,
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.rect")]
struct CanvasContextRectPathArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(required)]
    width: f64,
    #[webidl(required)]
    height: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.fillRect")]
struct CanvasContextFillRectArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(required)]
    width: f64,
    #[webidl(required)]
    height: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.clearRect")]
struct CanvasContextClearRectArgs {
    #[webidl(required, converter = "unrestricted_double")]
    x: f64,
    #[webidl(required, converter = "unrestricted_double")]
    y: f64,
    #[webidl(required, converter = "unrestricted_double")]
    width: f64,
    #[webidl(required, converter = "unrestricted_double")]
    height: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.arc")]
struct CanvasContextArcArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(required)]
    radius: f64,
    #[webidl(required, name = "startAngle")]
    start_angle: f64,
    #[webidl(required, name = "endAngle")]
    end_angle: f64,
    #[webidl(default = false)]
    counterclockwise: bool,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.arcTo")]
struct CanvasContextArcToArgs {
    #[webidl(required)]
    x1: f64,
    #[webidl(required)]
    y1: f64,
    #[webidl(required)]
    x2: f64,
    #[webidl(required)]
    y2: f64,
    #[webidl(required)]
    radius: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.ellipse")]
struct CanvasContextEllipseArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(required, name = "radiusX")]
    radius_x: f64,
    #[webidl(required, name = "radiusY")]
    radius_y: f64,
    #[webidl(required)]
    rotation: f64,
    #[webidl(required, name = "startAngle")]
    start_angle: f64,
    #[webidl(required, name = "endAngle")]
    end_angle: f64,
    #[webidl(default = false)]
    counterclockwise: bool,
}

#[derive(Clone, Copy, Debug, webidl::WebIdlEnum)]
#[webidl(name = "CanvasFillRule", rename_all = "lowercase")]
enum CanvasFillRule {
    NonZero,
    EvenOdd,
}

impl From<CanvasFillRule> for PaintFillRule {
    fn from(rule: CanvasFillRule) -> Self {
        match rule {
            CanvasFillRule::NonZero => Self::NonZero,
            CanvasFillRule::EvenOdd => Self::EvenOdd,
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.fill")]
struct CanvasFillArgs {
    #[webidl(name = "fillRule", converter = "enum", default = CanvasFillRule::NonZero)]
    fill_rule: CanvasFillRule,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.fill")]
struct CanvasFillPathArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Path2D)]
    path: v8::Local<'s, v8::Object>,
    #[webidl(name = "fillRule", converter = "enum", default = CanvasFillRule::NonZero)]
    fill_rule: CanvasFillRule,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.stroke")]
struct CanvasStrokePathArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Path2D)]
    path: v8::Local<'s, v8::Object>,
}

pub(crate) fn is_canvas_context_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    web_api_interfaces::CanvasRenderingContext2D::is_instance(scope, receiver)
        || web_api_interfaces::OffscreenCanvasRenderingContext2D::is_instance(scope, receiver)
}

fn require_canvas_context_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &str,
) -> bool {
    if is_canvas_context_receiver(scope, receiver) {
        return true;
    }
    throw_type_error(
        scope,
        &format!("CanvasRenderingContext2D.{member} called on incompatible receiver."),
    );
    false
}

pub(crate) fn canvas_context_fill_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    get_canvas_style(scope, args.this(), rv, StyleSlot::Fill);
}

pub(crate) fn canvas_context_fill_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    assign_canvas_style(scope, args, rv, StyleSlot::Fill);
}

fn get_canvas_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    style: StyleSlot,
) {
    let member = match style {
        StyleSlot::Fill => "fillStyle getter",
        StyleSlot::Stroke => "strokeStyle getter",
    };
    if !require_canvas_context_receiver(scope, context, member) {
        return;
    }
    let CanvasStyle::Color(color) = canvas_style(scope, context, style) else {
        if let Some(pattern) = style.pattern_object(scope, context) {
            rv.set(pattern.into());
        }
        return;
    };
    let css = serialize_canvas_color(color);
    rv.set(
        v8_string(scope, &css)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

fn assign_canvas_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    style: StyleSlot,
) {
    let (property, member) = match style {
        StyleSlot::Fill => ("fillStyle", "fillStyle setter"),
        StyleSlot::Stroke => ("strokeStyle", "strokeStyle setter"),
    };
    if !require_canvas_context_receiver(scope, args.this(), member) {
        return;
    }
    if let Ok(pattern) = v8::Local::<v8::Object>::try_from(args.get(0))
        && web_api_interfaces::CanvasPattern::is_instance(scope, pattern)
    {
        style.set_pattern(scope, args.this(), pattern);
        rv.set_undefined();
        return;
    }
    let color =
        canvas_context_dom_string_value(scope, args.get(0), "CanvasRenderingContext2D", property)
            .and_then(|value| moli_css_parse::parse_absolute_css_color(&value));
    if let Some(color) = color {
        style.set_color(scope, args.this(), color);
    }
    rv.set_undefined();
}

pub(crate) fn canvas_context_font_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "font getter") {
        return;
    }
    let value = context_string_slot(scope, args.this(), CANVAS_CONTEXT_FONT_SLOT)
        .unwrap_or_else(|| "10px sans-serif".to_owned());
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set(v8::String::empty(scope).into());
    }
}

pub(crate) fn canvas_context_font_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "font setter") {
        return;
    }
    let Some(font) =
        canvas_context_dom_string_value(scope, args.get(0), "CanvasRenderingContext2D", "font")
    else {
        rv.set_undefined();
        return;
    };
    set_context_string_slot(scope, args.this(), CANVAS_CONTEXT_FONT_SLOT, &font);
    rv.set_undefined();
}

pub(crate) fn canvas_context_image_smoothing_enabled_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "imageSmoothingEnabled getter") {
        return;
    }
    let value = context_bool_slot(
        scope,
        args.this(),
        CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT,
    )
    .unwrap_or(true);
    rv.set(v8::Boolean::new(scope, value).into());
}

pub(crate) fn canvas_context_image_smoothing_enabled_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "imageSmoothingEnabled setter") {
        return;
    }
    let Some(value) = canvas_context_boolean_value(
        scope,
        args.get(0),
        "CanvasRenderingContext2D",
        "imageSmoothingEnabled",
    ) else {
        rv.set_undefined();
        return;
    };
    set_context_bool_slot(
        scope,
        args.this(),
        CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT,
        value,
    );
    rv.set_undefined();
}

pub(crate) fn canvas_context_image_smoothing_quality_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "imageSmoothingQuality getter") {
        return;
    }
    let value = context_string_slot(
        scope,
        args.this(),
        CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT,
    )
    .unwrap_or_else(|| DEFAULT_IMAGE_SMOOTHING_QUALITY.to_owned());
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

pub(crate) fn canvas_context_image_smoothing_quality_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "imageSmoothingQuality setter") {
        return;
    }
    let Some(quality) = canvas_context_image_smoothing_quality_value(scope, args.get(0)) else {
        rv.set_undefined();
        return;
    };
    set_context_string_slot(
        scope,
        args.this(),
        CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT,
        quality.label(),
    );
    rv.set_undefined();
}

fn canvas_required_unrestricted_double_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
    prefix: &'static str,
) -> Option<f64> {
    match webidl::argument::<webidl::UnrestrictedDouble>(
        scope,
        args,
        index,
        webidl::Context::argument(prefix, (index + 1) as usize),
    ) {
        Ok(value) => Some(f64::from(value)),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

fn canvas_context_boolean_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    owner: &'static str,
    property: &'static str,
) -> Option<bool> {
    match webidl::convert::<webidl::Boolean>(scope, value, webidl::Context::member(owner, property))
    {
        Ok(value) => Some(value.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

fn canvas_context_image_smoothing_quality_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<ImageSmoothingQuality> {
    match webidl::convert::<webidl::EnumValue<ImageSmoothingQuality>>(
        scope,
        value,
        webidl::Context::member("CanvasRenderingContext2D", "imageSmoothingQuality"),
    ) {
        Ok(value) => Some(value.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

pub(crate) fn canvas_context_global_alpha_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "globalAlpha getter") {
        return;
    }
    let value = context_number_slot(scope, args.this(), CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT)
        .unwrap_or(DEFAULT_GLOBAL_ALPHA);
    rv.set(v8::Number::new(scope, value).into());
}

pub(crate) fn canvas_context_global_alpha_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "globalAlpha setter") {
        return;
    }
    canvas_context_global_alpha_assign(scope, args.this(), args.get(0));
    rv.set_undefined();
}

fn canvas_context_global_alpha_assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    // Per HTML spec: globalAlpha is an `unrestricted double`. The WebIDL
    // conversion itself must throw TypeError on values that aren't
    // convertible (e.g. Symbol) — only AFTER coercion succeeds do we
    // silently ignore non-finite / out-of-range numbers per the canvas
    // setter semantics.
    let unrestricted = match webidl::convert::<webidl::UnrestrictedDouble>(
        scope,
        value,
        webidl::Context::member("CanvasRenderingContext2D", "globalAlpha"),
    ) {
        Ok(value) => value,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let raw = f64::from(unrestricted);
    if !raw.is_finite() || !(0.0..=1.0).contains(&raw) {
        return;
    }
    set_context_number_slot(scope, holder, CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT, raw);
}

pub(crate) fn canvas_context_global_composite_operation_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "globalCompositeOperation getter") {
        return;
    }
    let value = context_string_slot(
        scope,
        args.this(),
        CANVAS_CONTEXT_GLOBAL_COMPOSITE_OPERATION_SLOT,
    )
    .unwrap_or_else(|| DEFAULT_GLOBAL_COMPOSITE_OPERATION.to_owned());
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

pub(crate) fn canvas_context_global_composite_operation_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "globalCompositeOperation setter") {
        return;
    }
    canvas_context_global_composite_operation_assign(scope, args.this(), args.get(0));
    rv.set_undefined();
}

fn canvas_context_global_composite_operation_assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    // Per HTML spec: setting an unrecognised value for globalCompositeOperation
    // (legacy aliases like `darker`/`clear`/`highlight`, capitalised variants,
    // unknown strings) must leave the property unchanged. Only the canonical
    // lowercase tokens listed in VALID_GLOBAL_COMPOSITE_OPERATIONS are accepted.
    let Some(string) = canvas_context_dom_string_value(
        scope,
        value,
        "CanvasRenderingContext2D",
        "globalCompositeOperation",
    ) else {
        return;
    };
    let Some(canonical) = canvas_composite_operation_canonical(&string) else {
        return;
    };
    set_context_string_slot(
        scope,
        holder,
        CANVAS_CONTEXT_GLOBAL_COMPOSITE_OPERATION_SLOT,
        canonical,
    );
}

fn context_string_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<String> {
    get_private_value(scope, object, slot)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

fn context_bool_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<bool> {
    get_private_value(scope, object, slot).map(|value| value.boolean_value(scope))
}

fn context_number_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<f64> {
    get_private_value(scope, object, slot).and_then(|value| value.number_value(scope))
}

fn set_context_string_slot(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: &str,
) {
    if let Some(value) = v8_string(scope, value) {
        set_private_value(scope, object, slot, value.into());
    }
}

fn set_context_bool_slot(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: bool,
) {
    let value = v8::Boolean::new(scope, value);
    set_private_value(scope, object, slot, value.into());
}

fn set_context_number_slot(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: f64,
) {
    let value = v8::Number::new(scope, value);
    set_private_value(scope, object, slot, value.into());
}

pub(crate) fn canvas_context_fill_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated fillRect binding validates the receiver");
    let Some(parsed) = webidl::parse_args::<CanvasContextFillRectArgs>(scope, &args) else {
        return;
    };
    if ![parsed.x, parsed.y, parsed.width, parsed.height]
        .into_iter()
        .all(f64::is_finite)
        || parsed.width == 0.0
        || parsed.height == 0.0
    {
        return;
    }
    let Some(canvas) = canvas_owner_from_context(scope, context) else {
        return;
    };
    let path_state = canvas_path_state(scope, context);
    let state = path_state.borrow();
    if state.inverse_transform().is_none() {
        return;
    }
    let transform = state.transform();
    drop(state);
    let paint = context_paint(scope, context, StyleSlot::Fill, transform);
    // Axis-aligned rectangles with whole-pixel edges have uniform coverage.
    // Fractional edges and non-axis-aligned shapes still need antialiasing.
    if let Some(pattern) = &paint.pattern
        && let [_, 0.0, 0.0, _, _, _] = transform.coefficients
    {
        let bounds = kurbo::Affine::new(transform.coefficients).transform_rect_bbox(
            kurbo::Rect::from_origin_size((parsed.x, parsed.y), (parsed.width, parsed.height))
                .abs(),
        );
        if bounds.is_finite() && bounds == bounds.round() {
            let alpha = clamp_unit_f32(paint.ink.alpha);
            with_canvas_like_pixels_mut(scope, canvas, true, |pixels, width, height| {
                let surface = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
                composite_canvas_region(
                    pixels,
                    width,
                    surface.intersect(bounds),
                    paint.operation,
                    |x, y, dst| {
                        pattern.composite_row(dst, x, y, paint.operation, |_| alpha);
                    },
                );
            });
            return;
        }
    }
    // Rectangles use local coordinates and must leave the default path untouched.
    let mut rectangle = super::path::Canvas2dPathState::default();
    rectangle.rect(parsed.x, parsed.y, parsed.width, parsed.height);
    let fragment = PaintFragment::Fill {
        fill_rule: moli_layout::PaintFillRule::NonZero,
        shape: PaintShape::Path(rectangle.paint_path()),
        brush: PaintBrush::Solid(paint.ink),
        transform,
    };
    rasterize_canvas_fragment(scope, canvas, fragment, paint);
}

fn canvas_context_clear_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated clearRect binding validates the receiver");
    let Some(parsed) = webidl::parse_args::<CanvasContextClearRectArgs>(scope, &args) else {
        return;
    };
    let CanvasContextClearRectArgs {
        x,
        y,
        width,
        height,
    } = parsed;
    if width == 0.0 || height == 0.0 || ![x, y, width, height].into_iter().all(f64::is_finite) {
        return;
    }
    let Some(canvas) = canvas_owner_from_context(scope, context) else {
        return;
    };
    let path_state = canvas_path_state(scope, context);
    let state = path_state.borrow();
    if state.inverse_transform().is_none() {
        return;
    }
    let corners = [
        (x, y),
        (x + width, y),
        (x + width, y + height),
        (x, y + height),
    ]
    .map(|(x, y)| state.map_point(x, y));
    drop(state);
    let _ = with_canvas_like_pixels_mut(scope, canvas, true, |pixels, width, height| {
        clear_transformed_rect(pixels, width, height, corners);
    });
}

pub(crate) fn canvas_path_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextRectPathArgs>(scope, &args) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.rect(parsed.x, parsed.y, parsed.width, parsed.height);
    });
}

pub(crate) fn canvas_context_begin_path_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "beginPath") {
        return;
    }
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| state.begin_path());
}

pub(crate) fn canvas_path_close_path_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| state.close_path());
}

pub(crate) fn canvas_path_move_to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextMoveToArgs>(scope, &args) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| state.move_to(parsed.x, parsed.y));
}

pub(crate) fn canvas_path_line_to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextLineToArgs>(scope, &args) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| state.line_to(parsed.x, parsed.y));
}

pub(crate) fn canvas_path_quadratic_curve_to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextQuadraticCurveToArgs>(scope, &args) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.quadratic_curve_to(parsed.cpx, parsed.cpy, parsed.x, parsed.y);
    });
}

pub(crate) fn canvas_path_bezier_curve_to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextBezierCurveToArgs>(scope, &args) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.bezier_curve_to(
            parsed.cp1x,
            parsed.cp1y,
            parsed.cp2x,
            parsed.cp2y,
            parsed.x,
            parsed.y,
        );
    });
}

pub(crate) fn canvas_path_arc_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextArcArgs>(scope, &args) else {
        return;
    };
    if ![
        parsed.x,
        parsed.y,
        parsed.radius,
        parsed.start_angle,
        parsed.end_angle,
    ]
    .into_iter()
    .all(f64::is_finite)
    {
        return;
    }
    if parsed.radius < 0.0 {
        webidl::throw_index_size_error(scope);
        rv.set_undefined();
        return;
    }
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.arc(
            parsed.x,
            parsed.y,
            parsed.radius,
            parsed.start_angle,
            parsed.end_angle,
            parsed.counterclockwise,
        );
    });
    rv.set_undefined();
}

pub(crate) fn canvas_path_arc_to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextArcToArgs>(scope, &args) else {
        return;
    };
    if ![parsed.x1, parsed.y1, parsed.x2, parsed.y2, parsed.radius]
        .into_iter()
        .all(f64::is_finite)
    {
        return;
    }
    if parsed.radius < 0.0 {
        webidl::throw_index_size_error(scope);
        rv.set_undefined();
        return;
    }
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.arc_to(parsed.x1, parsed.y1, parsed.x2, parsed.y2, parsed.radius);
    });
    rv.set_undefined();
}

pub(crate) fn canvas_path_ellipse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextEllipseArgs>(scope, &args) else {
        return;
    };
    if ![
        parsed.x,
        parsed.y,
        parsed.radius_x,
        parsed.radius_y,
        parsed.rotation,
        parsed.start_angle,
        parsed.end_angle,
    ]
    .into_iter()
    .all(f64::is_finite)
    {
        return;
    }
    if parsed.radius_x < 0.0 || parsed.radius_y < 0.0 {
        webidl::throw_index_size_error(scope);
        rv.set_undefined();
        return;
    }
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.ellipse(
            parsed.x,
            parsed.y,
            parsed.radius_x,
            parsed.radius_y,
            parsed.rotation,
            parsed.start_angle,
            parsed.end_angle,
            parsed.counterclockwise,
        );
    });
    rv.set_undefined();
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.translate")]
struct CanvasContextTranslateArgs {
    #[webidl(required, converter = "unrestricted_double")]
    x: f64,
    #[webidl(required, converter = "unrestricted_double")]
    y: f64,
}

pub(crate) fn canvas_context_translate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(CanvasContextTranslateArgs { x, y }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let context = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated translate binding validates the receiver");
    let path_state = canvas_path_state(scope, context);
    with_path_state(&path_state, |state| state.translate(x, y));
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.scale")]
struct CanvasContextScaleArgs {
    #[webidl(required, converter = "unrestricted_double")]
    x: f64,
    #[webidl(required, converter = "unrestricted_double")]
    y: f64,
}

pub(crate) fn canvas_context_scale_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(CanvasContextScaleArgs { x, y }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let context = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated scale binding validates the receiver");
    let path_state = canvas_path_state(scope, context);
    with_path_state(&path_state, |state| state.scale(x, y));
}

pub(crate) fn canvas_context_rotate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "rotate") {
        return;
    }
    let prefix = "CanvasRenderingContext2D.rotate";
    let Some(angle) = canvas_required_unrestricted_double_arg(scope, &args, 0, prefix) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| state.rotate(angle));
}

pub(crate) fn canvas_context_transform_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "transform") {
        return;
    }
    let Some([a, b, c, d, e, f]) =
        super::transform::transform_arguments(scope, &args, "CanvasRenderingContext2D.transform")
    else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.concatenate_transform(a, b, c, d, e, f);
    });
}

pub(crate) fn canvas_context_set_transform_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "setTransform") {
        return;
    }
    let Some([a, b, c, d, e, f]) = super::transform::set_transform_arguments(scope, &args) else {
        return;
    };
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| {
        state.set_transform(a, b, c, d, e, f);
    });
}

pub(crate) fn canvas_context_reset_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if require_canvas_context_receiver(scope, args.this(), "reset")
        && let Some(canvas) = canvas_owner_from_context(scope, args.this())
    {
        super::backing_store::reset_canvas_like_backing_store(scope, canvas);
    }
}

pub(crate) fn canvas_context_reset_transform_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "resetTransform") {
        return;
    }
    let path_state = canvas_path_state(scope, args.this());
    with_path_state(&path_state, |state| state.reset_transform());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.clip")]
struct CanvasClipRuleArgs {
    #[webidl(name = "fillRule", converter = "enum", default = CanvasFillRule::NonZero)]
    _rule: CanvasFillRule,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.clip")]
struct CanvasClipPathArgs<'s> {
    #[webidl(name = "path", required, interface = web_api_interfaces::Path2D)]
    _path: v8::Local<'s, v8::Object>,
    #[webidl(name = "fillRule", converter = "enum", default = CanvasFillRule::NonZero)]
    _rule: CanvasFillRule,
}

pub(crate) fn canvas_context_clip_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    // Even before the backend applies a clip, argument conversion can run script.
    if args.length() >= 2 || path_2d_object(scope, args.get(0)).is_some() {
        let _ = webidl::parse_args::<CanvasClipPathArgs>(scope, &args);
    } else {
        let _ = webidl::parse_args::<CanvasClipRuleArgs>(scope, &args);
    }
}

pub(crate) fn canvas_context_fill_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (path, fill_rule) = if args.length() >= 2 || path_2d_object(scope, args.get(0)).is_some() {
        let Some(parsed) = webidl::parse_args::<CanvasFillPathArgs>(scope, &args) else {
            return;
        };
        (Some(parsed.path), parsed.fill_rule)
    } else {
        let Some(parsed) = webidl::parse_args::<CanvasFillArgs>(scope, &args) else {
            return;
        };
        (None, parsed.fill_rule)
    };
    let Some(canvas) = canvas_owner_from_context(scope, args.this()) else {
        return;
    };
    let current_path = canvas_path_state(scope, args.this());
    let transform = {
        let current = current_path.borrow();
        if current.inverse_transform().is_none() {
            return;
        }
        current.transform()
    };
    let paint = context_paint(scope, args.this(), StyleSlot::Fill, transform);
    let (path, transform) = match path {
        Some(path) => (canvas_path_state(scope, path), transform),
        None => (current_path, PaintTransform2D::IDENTITY),
    };
    let path = {
        let path = path.borrow();
        if path.is_empty() {
            return;
        }
        // Canvas dimension reads during rasterization can run script.
        path.paint_path()
    };
    let fragment = PaintFragment::Fill {
        fill_rule: fill_rule.into(),
        shape: PaintShape::Path(path),
        brush: PaintBrush::Solid(paint.ink),
        transform,
    };
    rasterize_canvas_fragment(scope, canvas, fragment, paint);
}

pub(crate) fn canvas_context_stroke_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let path = if args.length() > 0 {
        let Some(parsed) = webidl::parse_args::<CanvasStrokePathArgs>(scope, &args) else {
            return;
        };
        Some(parsed.path)
    } else {
        None
    };
    let Some(canvas) = canvas_owner_from_context(scope, args.this()) else {
        return;
    };
    let current_path = canvas_path_state(scope, args.this());
    let supplied_path = path.map(|path| canvas_path_state(scope, path));
    let (path, transform) = {
        let current = current_path.borrow();
        let path = if let Some(path) = supplied_path {
            let path = path.borrow();
            if path.is_empty() || current.inverse_transform().is_none() {
                return;
            }
            path.paint_path()
        } else {
            if current.is_empty() {
                return;
            }
            let Some(path) = current.stroke_path() else {
                return;
            };
            path
        };
        (path, current.transform())
    };
    let paint = context_paint(scope, args.this(), StyleSlot::Stroke, transform);
    let stroke = context_stroke(scope, args.this(), path, transform, paint.ink);
    rasterize_canvas_fragment(scope, canvas, PaintFragment::Stroke(stroke), paint);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.strokeRect")]
struct CanvasContextStrokeRectArgs {
    #[webidl(required, converter = "unrestricted_double")]
    x: f64,
    #[webidl(required, converter = "unrestricted_double")]
    y: f64,
    #[webidl(required, converter = "unrestricted_double")]
    width: f64,
    #[webidl(required, converter = "unrestricted_double")]
    height: f64,
}

pub(crate) fn canvas_context_stroke_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(CanvasContextStrokeRectArgs {
        x,
        y,
        width,
        height,
    }) = webidl::parse_args(scope, &args)
    else {
        return;
    };
    if ![x, y, width, height].into_iter().all(f64::is_finite) {
        return;
    }
    let context = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated strokeRect binding validates the receiver");
    let Some(canvas) = canvas_owner_from_context(scope, context) else {
        return;
    };
    let path_state = canvas_path_state(scope, context);
    // strokeRect must not alter the current default path.
    let path = with_path_state(&path_state, |state| {
        let mut rect_path = super::path::Canvas2dPathState::default();
        rect_path.rect(x, y, width, height);
        state.inverse_transform()?;
        Some((rect_path.paint_path(), state.transform()))
    });
    let Some((path, transform)) = path else {
        return;
    };
    let paint = context_paint(scope, context, StyleSlot::Stroke, transform);
    let stroke = context_stroke(scope, context, path, transform, paint.ink);
    rasterize_canvas_fragment(scope, canvas, PaintFragment::Stroke(stroke), paint);
}

pub(crate) fn canvas_context_line_width_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineWidth getter") {
        return;
    }
    let value = context_number_slot(scope, args.this(), CANVAS_CONTEXT_LINE_WIDTH_SLOT)
        .unwrap_or(DEFAULT_LINE_WIDTH);
    rv.set(v8::Number::new(scope, value).into());
}

pub(crate) fn canvas_context_line_width_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineWidth setter") {
        return;
    }
    canvas_context_positive_number_assign(
        scope,
        args.this(),
        args.get(0),
        CANVAS_CONTEXT_LINE_WIDTH_SLOT,
    );
    rv.set_undefined();
}

pub(crate) fn canvas_context_miter_limit_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "miterLimit getter") {
        return;
    }
    let value = context_number_slot(scope, args.this(), CANVAS_CONTEXT_MITER_LIMIT_SLOT)
        .unwrap_or(DEFAULT_MITER_LIMIT);
    rv.set(v8::Number::new(scope, value).into());
}

pub(crate) fn canvas_context_miter_limit_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "miterLimit setter") {
        return;
    }
    canvas_context_positive_number_assign(
        scope,
        args.this(),
        args.get(0),
        CANVAS_CONTEXT_MITER_LIMIT_SLOT,
    );
    rv.set_undefined();
}

pub(crate) fn canvas_context_line_dash_offset_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineDashOffset getter") {
        return;
    }
    let value = context_number_slot(scope, args.this(), CANVAS_CONTEXT_LINE_DASH_OFFSET_SLOT)
        .unwrap_or(DEFAULT_LINE_DASH_OFFSET);
    rv.set(v8::Number::new(scope, value).into());
}

pub(crate) fn canvas_context_line_dash_offset_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineDashOffset setter") {
        return;
    }
    // A non-finite value is ignored per the canvas setter semantics.
    let value = webidl::convert::<webidl::UnrestrictedDouble>(
        scope,
        args.get(0),
        webidl::Context::member("CanvasRenderingContext2D", "lineDashOffset"),
    );
    if let Ok(value) = value {
        let value = f64::from(value);
        if value.is_finite() {
            set_context_number_slot(
                scope,
                args.this(),
                CANVAS_CONTEXT_LINE_DASH_OFFSET_SLOT,
                value,
            );
        }
    }
    rv.set_undefined();
}

pub(crate) fn canvas_context_line_cap_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineCap getter") {
        return;
    }
    let value = context_string_slot(scope, args.this(), CANVAS_CONTEXT_LINE_CAP_SLOT)
        .unwrap_or_else(|| DEFAULT_LINE_CAP.to_owned());
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

pub(crate) fn canvas_context_line_cap_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineCap setter") {
        return;
    }
    canvas_context_enum_string_assign(
        scope,
        args.this(),
        args.get(0),
        CANVAS_CONTEXT_LINE_CAP_SLOT,
        &["butt", "round", "square"],
    );
    rv.set_undefined();
}

pub(crate) fn canvas_context_line_join_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineJoin getter") {
        return;
    }
    let value = context_string_slot(scope, args.this(), CANVAS_CONTEXT_LINE_JOIN_SLOT)
        .unwrap_or_else(|| DEFAULT_LINE_JOIN.to_owned());
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

pub(crate) fn canvas_context_line_join_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "lineJoin setter") {
        return;
    }
    canvas_context_enum_string_assign(
        scope,
        args.this(),
        args.get(0),
        CANVAS_CONTEXT_LINE_JOIN_SLOT,
        &["miter", "round", "bevel"],
    );
    rv.set_undefined();
}

pub(crate) fn canvas_context_stroke_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    get_canvas_style(scope, args.this(), rv, StyleSlot::Stroke);
}

pub(crate) fn canvas_context_stroke_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    assign_canvas_style(scope, args, rv, StyleSlot::Stroke);
}

fn canvas_context_positive_number_assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    slot: &'static str,
) {
    let value = webidl::convert::<webidl::UnrestrictedDouble>(
        scope,
        value,
        webidl::Context::member("CanvasRenderingContext2D", slot),
    );
    if let Ok(value) = value {
        let value = f64::from(value);
        if value.is_finite() && value > 0.0 {
            set_context_number_slot(scope, holder, slot, value);
        }
    }
}

fn canvas_context_enum_string_assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    slot: &'static str,
    accepted: &[&'static str],
) {
    let Some(string) =
        canvas_context_dom_string_value(scope, value, "CanvasRenderingContext2D", slot)
    else {
        return;
    };
    if accepted.contains(&string.as_str()) {
        set_context_string_slot(scope, holder, slot, &string);
    }
}

fn with_path_state<T>(
    state: &std::cell::RefCell<super::path::Canvas2dPathState>,
    update: impl FnOnce(&mut super::path::Canvas2dPathState) -> T,
) -> T {
    update(&mut state.borrow_mut())
}

/// Resolve one drawing operation before borrowing the canvas pixels. The
/// pattern always uses the current CTM, even for an already transformed path.
struct CanvasPaint {
    ink: PaintColor,
    pattern: Option<moli_canvas::PatternSampler>,
    operation: CompositeOperation,
}

fn context_paint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    slot: StyleSlot,
    ctm: PaintTransform2D,
) -> CanvasPaint {
    let global_alpha = context_number_slot(scope, context, CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT)
        .unwrap_or(DEFAULT_GLOBAL_ALPHA);
    let (ink, pattern) = match canvas_style(scope, context, slot) {
        CanvasStyle::Color(color) => {
            let [r, g, b, a] = canvas_srgb_components(color);
            (
                PaintColor::new(r, g, b, (f64::from(a) * global_alpha) as f32),
                None,
            )
        }
        // Only the alpha channel of a pattern's shape raster is used.
        CanvasStyle::Pattern(pattern) => (
            PaintColor::new(0.0, 0.0, 0.0, global_alpha as f32),
            Some(pattern.sampler(ctm)),
        ),
    };
    CanvasPaint {
        ink,
        pattern,
        operation: context_composite_operation(scope, context),
    }
}

fn context_stroke<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    path: moli_layout::PaintPath,
    transform: PaintTransform2D,
    color: PaintColor,
) -> PaintStroke {
    let join = match context_string_slot(scope, context, CANVAS_CONTEXT_LINE_JOIN_SLOT).as_deref() {
        Some("round") => PaintLineJoin::Round,
        Some("bevel") => PaintLineJoin::Bevel,
        _ => PaintLineJoin::Miter,
    };
    let cap = match context_string_slot(scope, context, CANVAS_CONTEXT_LINE_CAP_SLOT).as_deref() {
        Some("round") => PaintLineCap::Round,
        Some("square") => PaintLineCap::Square,
        _ => PaintLineCap::Butt,
    };
    PaintStroke {
        path,
        color,
        width: context_number_slot(scope, context, CANVAS_CONTEXT_LINE_WIDTH_SLOT)
            .unwrap_or(DEFAULT_LINE_WIDTH) as f32,
        join,
        start_cap: cap,
        end_cap: cap,
        miter_limit: context_number_slot(scope, context, CANVAS_CONTEXT_MITER_LIMIT_SLOT)
            .unwrap_or(DEFAULT_MITER_LIMIT) as f32,
        dash_pattern: context_line_dash(scope, context),
        dash_offset: context_number_slot(scope, context, CANVAS_CONTEXT_LINE_DASH_OFFSET_SLOT)
            .unwrap_or(DEFAULT_LINE_DASH_OFFSET) as f32,
        transform,
    }
}

fn context_line_dash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Vec<f32> {
    let Some(array) = get_private_value(scope, context, CANVAS_CONTEXT_LINE_DASH_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        return Vec::new();
    };
    (0..array.length())
        .filter_map(|index| array.get_index(scope, index))
        .filter_map(|value| value.number_value(scope))
        .map(|value| value as f32)
        .collect()
}

fn context_composite_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> CompositeOperation {
    context_string_slot(
        scope,
        context,
        CANVAS_CONTEXT_GLOBAL_COMPOSITE_OPERATION_SLOT,
    )
    .as_deref()
    .and_then(CompositeOperation::parse)
    .unwrap_or_default()
}

fn rasterize_canvas_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    mut fragment: PaintFragment,
    paint: CanvasPaint,
) {
    let CanvasPaint {
        pattern, operation, ..
    } = paint;
    let _ = with_canvas_like_pixels_mut(scope, canvas, true, |pixels, width, height| {
        let (bounds, transform) = match &mut fragment {
            PaintFragment::Fill {
                shape, transform, ..
            } => (canvas_raster_bounds(shape.bounds()), transform),
            PaintFragment::Stroke(stroke) => {
                // Include square caps and the farthest permitted miter join.
                let outset = f64::from(stroke.width) * f64::from(stroke.miter_limit.max(1.0));
                (
                    canvas_raster_bounds(stroke.path.bounds).inflate(outset, outset),
                    &mut stroke.transform,
                )
            }
            _ => unreachable!("Canvas path drawing only rasterizes fills and strokes"),
        };
        let surface = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let transformed_bounds =
            kurbo::Affine::new(transform.coefficients).transform_rect_bbox(bounds);
        let region =
            if bounds.is_finite() && transformed_bounds.is_finite() && transform.is_finite() {
                // Retain the antialiased fringe and preserve the canvas pixel grid.
                surface.intersect(transformed_bounds.inflate(1.0, 1.0).expand())
            } else {
                surface
            };
        let region_width = region.width() as u32;
        let region_height = region.height() as u32;
        if region_width == 0 || region_height == 0 {
            if operation.affects_transparent_source() {
                pixels.fill(0);
            }
            return;
        }
        let offset = PaintTransform2D::new([1.0, 0.0, 0.0, 1.0, -region.x0, -region.y0]);
        *transform = offset.concatenate(*transform);
        let mut snapshot = PaintSnapshot::new(
            PaintViewport::new(region_width, region_height, 1.0),
            PaintColor::new(0.0, 0.0, 0.0, 0.0),
        );
        snapshot.push_fragment(fragment);
        if let Ok(raster) = moli_paint::raster_snapshot(&snapshot)
            && raster.width == region_width
            && raster.height == region_height
        {
            let mut rows = raster.rgba.chunks_exact(region_width as usize * 4);
            composite_canvas_region(pixels, width, region, operation, |x, y, destination| {
                let source = rows.next().expect("one raster row per destination row");
                if let Some(pattern) = &pattern {
                    let mask = source.as_chunks::<4>().0;
                    pattern.composite_row(destination, x, y, operation, |i| mask[i][3]);
                } else if operation == CompositeOperation::SourceOver {
                    composite_rgba8_over(destination.as_flattened_mut(), source);
                } else {
                    for (dst, src) in destination.iter_mut().zip(source.as_chunks::<4>().0) {
                        *dst = operation.apply_rgba8(*dst, *src);
                    }
                }
            });
        }
    });
}

/// Direct fills and cropped rasters must both apply unbounded operators to
/// the transparent source outside the shape, including off-canvas draws.
fn composite_canvas_region(
    pixels: &mut [u8],
    width: u32,
    region: kurbo::Rect,
    operation: CompositeOperation,
    mut draw_row: impl FnMut(u32, u32, &mut [[u8; 4]]),
) {
    let unbounded = operation.affects_transparent_source();
    if region.is_zero_area() || pixels.is_empty() {
        if unbounded {
            pixels.fill(0);
        }
        return;
    }
    let pixels = pixels.as_chunks_mut::<4>().0;
    let stride = width as usize;
    let top = region.y0 as usize * stride;
    let bottom = region.y1 as usize * stride;
    if unbounded {
        pixels[..top].fill([0; 4]);
        pixels[bottom..].fill([0; 4]);
    }
    for (y, row) in (region.y0 as u32..).zip(pixels[top..bottom].chunks_exact_mut(stride)) {
        let left = region.x0 as usize;
        let right = region.x1 as usize;
        if unbounded {
            row[..left].fill([0; 4]);
            row[right..].fill([0; 4]);
        }
        draw_row(left as u32, y, &mut row[left..right]);
    }
}

fn canvas_raster_bounds(rect: moli_layout::PaintRect) -> kurbo::Rect {
    kurbo::Rect::from_origin_size(
        (f64::from(rect.x), f64::from(rect.y)),
        (f64::from(rect.width), f64::from(rect.height)),
    )
}

pub(crate) fn canvas_context_is_point_in_path_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Boolean::new(scope, false).into());
}

fn text_position_is_valid(x: f64, y: f64, max_width: Option<f64>) -> bool {
    x.is_finite() && y.is_finite() && max_width.is_none_or(|width| width.is_finite() && width > 0.0)
}

pub(crate) fn canvas_context_fill_text_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(canvas) = canvas_owner_from_context(scope, args.this()) else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<CanvasContextFillTextArgs>(scope, &args) else {
        return;
    };
    if !text_position_is_valid(parsed.x, parsed.y, parsed.max_width) {
        return;
    }
    draw_canvas_context_text(
        scope,
        args.this(),
        canvas,
        &parsed.text,
        parsed.x,
        parsed.y,
        StyleSlot::Fill,
    );
}

pub(crate) fn canvas_context_stroke_text_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(canvas) = canvas_owner_from_context(scope, args.this()) else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<CanvasContextStrokeTextArgs>(scope, &args) else {
        return;
    };
    if !text_position_is_valid(parsed.x, parsed.y, parsed.max_width) {
        return;
    }
    draw_canvas_context_text(
        scope,
        args.this(),
        canvas,
        &parsed.text,
        parsed.x,
        parsed.y,
        StyleSlot::Stroke,
    );
}

fn draw_canvas_context_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    canvas: v8::Local<'s, v8::Object>,
    text: &str,
    x: f64,
    y: f64,
    style: StyleSlot,
) {
    if text.is_empty() {
        return;
    }
    let transform = {
        let path = canvas_path_state(scope, context);
        let state = path.borrow();
        if state.inverse_transform().is_none() {
            return;
        }
        state.transform()
    };
    let font = context_string_slot(scope, context, CANVAS_CONTEXT_FONT_SLOT)
        .unwrap_or_else(|| DEFAULT_FONT.to_owned());
    let baseline = canvas_text_baseline(scope, context);
    // The current text backend shapes left-to-right runs.
    let x = match canvas_text_align(scope, context) {
        TextAlign::Left | TextAlign::Start => x,
        TextAlign::Center => x - measure_text_width(text, &font) / 2.0,
        TextAlign::Right | TextAlign::End => x - measure_text_width(text, &font),
    };
    let paint = context_paint(scope, context, style, transform);
    if paint.pattern.is_none() && transform == PaintTransform2D::IDENTITY {
        let rgba = paint.ink.components().map(clamp_unit_f32);
        let _ = with_canvas_like_pixels_mut(scope, canvas, true, |pixels, width, height| {
            draw_text_composited(
                pixels,
                width,
                height,
                text,
                x,
                y,
                &font,
                baseline,
                rgba,
                paint.operation,
            );
        });
        return;
    }

    // Both text styles use the bitmap font's coverage. Transform the glyphs
    // with the CTM, but apply the pattern's own transform only when sampling.
    let mut glyphs = super::path::Canvas2dPathState::default();
    moli_canvas::visit_text_rects(text, x, y, &font, baseline, |x, y, w, h| {
        glyphs.rect(x, y, w, h);
    });
    if glyphs.is_empty() {
        return;
    }
    let fragment = PaintFragment::Fill {
        fill_rule: PaintFillRule::NonZero,
        shape: PaintShape::Path(glyphs.paint_path()),
        brush: PaintBrush::Solid(paint.ink),
        transform,
    };
    rasterize_canvas_fragment(scope, canvas, fragment, paint);
}

pub(crate) fn canvas_context_text_align_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let alignment = canvas_text_align(scope, args.this());
    let label: &'static str = alignment.into();
    rv.set(v8::String::new(scope, label).unwrap().into());
}

pub(crate) fn canvas_context_text_align_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) =
        canvas_context_dom_string_value(scope, args.get(0), "CanvasRenderingContext2D", "textAlign")
        && let Ok(alignment) = value.parse::<TextAlign>()
    {
        set_canvas_text_align(scope, args.this(), alignment);
    }
}

pub(crate) fn canvas_context_text_baseline_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let baseline = canvas_text_baseline(scope, args.this());
    rv.set(v8::String::new(scope, baseline.as_str()).unwrap().into());
}

pub(crate) fn canvas_context_text_baseline_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = canvas_context_dom_string_value(
        scope,
        args.get(0),
        "CanvasRenderingContext2D",
        "textBaseline",
    ) && let Some(baseline) = TextBaseline::parse(&value)
    {
        set_canvas_text_baseline(scope, args.this(), baseline);
    }
}

pub(crate) fn canvas_context_draw_image_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(canvas) = canvas_owner_from_context(scope, args.this()) else {
        return;
    };
    let Ok(source) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let frame_pixels = if web_api_interfaces::VideoFrame::is_instance(scope, source) {
        let Some(pixels) = moli_webapi::video_frame::draw_pixels(scope, source) else {
            return;
        };
        Some(pixels)
    } else {
        None
    };
    let image = image_element_for_draw(scope, args.this(), source, canvas);
    let owned_pixels;
    let canvas_pixels;
    let (source_pixels, source_width, source_height, presentation_size, origin_clean) =
        if let Some((pixels, width, height)) = &frame_pixels {
            canvas_pixels = None;
            (
                pixels.as_slice(),
                *width,
                *height,
                (f64::from(*width), f64::from(*height)),
                true,
            )
        } else if let Some((image, presentation_size, origin_clean)) = &image {
            canvas_pixels = None;
            (
                image.rgba.as_slice(),
                image.width,
                image.height,
                *presentation_size,
                *origin_clean,
            )
        } else if let Some((pixels, width, height)) =
            moli_webapi::image_bitmap::image_bitmap_pixels_copy(scope, source)
        {
            canvas_pixels = None;
            owned_pixels = pixels;
            (
                owned_pixels.as_slice(),
                width,
                height,
                (f64::from(width), f64::from(height)),
                true,
            )
        } else if let Some(decoded) = html_data_image_for_draw(scope, source) {
            canvas_pixels = None;
            let (width, height) = decoded.metadata.presentation_dimensions();
            let image = decoded.image;
            owned_pixels = image.rgba;
            (
                owned_pixels.as_slice(),
                image.width,
                image.height,
                (f64::from(width), f64::from(height)),
                true,
            )
        } else {
            let Some(storage) = canvas_like_pixels(scope, source) else {
                return;
            };
            let (width, height) = (storage.width, storage.height);
            canvas_pixels = Some(storage);
            (
                &[][..],
                width,
                height,
                (f64::from(width), f64::from(height)),
                canvas_like_origin_clean(scope, source),
            )
        };
    let (width, height) = presentation_size;
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return;
    }
    let Some(mut blit) = normalized_draw_image_args(scope, &args, width, height) else {
        return;
    };
    // Resolve the transform after argument conversion, which can run script.
    // Axis-aligned positive scales can reuse the regular image blitter.
    {
        let path = canvas_path_state(scope, args.this());
        let state = path.borrow();
        if state.inverse_transform().is_none() {
            return;
        }
        let [a, b, c, d, _, _] = state.transform().coefficients;
        if b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0 {
            (blit.dest_x, blit.dest_y) = state.map_point(blit.dest_x, blit.dest_y);
            blit.dest_width *= a;
            blit.dest_height *= d;
            if ![blit.dest_x, blit.dest_y, blit.dest_width, blit.dest_height]
                .into_iter()
                .all(f64::is_finite)
                || blit.dest_width == 0.0
                || blit.dest_height == 0.0
            {
                return;
            }
        }
    }
    // Convert from the source's presentation coordinates to its bitmap.
    let scale_x = f64::from(source_width) / width;
    let scale_y = f64::from(source_height) / height;
    blit.source_x *= scale_x;
    blit.source_y *= scale_y;
    blit.source_width *= scale_x;
    blit.source_height *= scale_y;

    let filter = if context_bool_slot(
        scope,
        args.this(),
        CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT,
    )
    .unwrap_or(true)
    {
        ScaleFilter::Bilinear
    } else {
        ScaleFilter::Nearest
    };
    let operation = context_composite_operation(scope, args.this());
    let alpha =
        context_number_slot(scope, args.this(), CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT).unwrap_or(1.0);
    let _ = with_canvas_like_pixels_mut(scope, canvas, origin_clean, |pixels, width, height| {
        // No V8 code runs while the source and destination slices are live.
        let canvas_source = canvas_pixels
            .as_ref()
            .map(|source| unsafe { source.draw_source(pixels) });
        let source_pixels = canvas_source.as_deref().unwrap_or(source_pixels);
        blit_draw_image_composited(
            pixels,
            width,
            height,
            source_pixels,
            source_width,
            source_height,
            blit,
            filter,
            operation,
            alpha,
        );
    });
}

fn image_element_for_draw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<(std::sync::Arc<moli_image::RgbaImage>, (f64, f64), bool)> {
    if !web_api_interfaces::HTMLImageElement::is_instance(scope, source)
        && !web_api_interfaces::SVGImageElement::is_instance(scope, source)
    {
        return None;
    }
    let realm = canvas_context_relevant_context(scope, context)?;
    let default_size = canvas_like_dimensions(scope, canvas)?;
    super::image_source::image_element_pixels(
        scope,
        source,
        realm,
        CanvasImageSize::Draw { default_size },
    )
}

fn html_data_image_for_draw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<moli_image::DecodedRasterImage> {
    let src = native_html_image_data_src(scope, source)?;
    decode_raster_data_url(&src)
}

fn native_html_image_data_src<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object(scope, source).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    image_selected_source(runtime, handle)
}

pub(crate) fn canvas_context_noop_callback(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}

pub(crate) fn canvas_context_set_line_dash_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if canvas_owner_from_context(scope, args.this()).is_none() {
        throw_type_error(
            scope,
            "CanvasRenderingContext2D.setLineDash: Illegal invocation",
        );
        return;
    }
    let sequence = match webidl::argument::<webidl::Sequence<webidl::UnrestrictedDouble>>(
        scope,
        &args,
        0,
        webidl::Context::argument("CanvasRenderingContext2D.setLineDash", 1),
    ) {
        Ok(sequence) => sequence,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let mut segments = sequence
        .0
        .into_iter()
        .map(|segment| segment.0)
        .collect::<Vec<_>>();
    if segments
        .iter()
        .any(|segment| !segment.is_finite() || *segment < 0.0)
    {
        return;
    }
    if segments.len() % 2 == 1 {
        let repeated = segments.clone();
        segments.extend(repeated);
    }
    let values = segments
        .into_iter()
        .map(|segment| v8::Number::new(scope, segment).into())
        .collect::<Vec<_>>();
    let line_dash = v8::Array::new_with_elements(scope, &values);
    set_private_value(
        scope,
        args.this(),
        CANVAS_CONTEXT_LINE_DASH_SLOT,
        line_dash.into(),
    );
}

pub(crate) fn canvas_context_get_line_dash_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if canvas_owner_from_context(scope, args.this()).is_none() {
        throw_type_error(
            scope,
            "CanvasRenderingContext2D.getLineDash: Illegal invocation",
        );
        return;
    }
    let Some(line_dash) = get_private_value(scope, args.this(), CANVAS_CONTEXT_LINE_DASH_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let values = (0..line_dash.length())
        .filter_map(|index| line_dash.get_index(scope, index))
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &values).into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createConicGradient")]
struct ConicGradientArgs {
    #[webidl(required, converter = "double")]
    _angle: f64,
    #[webidl(required, converter = "double")]
    _x: f64,
    #[webidl(required, converter = "double")]
    _y: f64,
}

pub(crate) fn canvas_context_create_conic_gradient_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if webidl::parse_args::<ConicGradientArgs>(scope, &args).is_none() {
        return;
    }
    let gradient = create_canvas_gradient(scope, args.this());
    rv.set(gradient.into());
}

pub(crate) fn canvas_context_create_linear_gradient_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if webidl::parse_args::<CanvasContextLinearGradientArgs>(scope, &args).is_none() {
        return;
    }

    let gradient = create_canvas_gradient(scope, args.this());
    rv.set(gradient.into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createRadialGradient")]
struct CanvasContextRadialGradientArgs {
    #[webidl(required, converter = "double")]
    _x0: f64,
    #[webidl(required, converter = "double")]
    _y0: f64,
    #[webidl(required, converter = "double")]
    r0: f64,
    #[webidl(required, converter = "double")]
    _x1: f64,
    #[webidl(required, converter = "double")]
    _y1: f64,
    #[webidl(required, converter = "double")]
    r1: f64,
}

/// `createRadialGradient(double x0, double y0, double r0, double x1, double y1, double r1)`.
///
/// The arguments are restricted `double`s, so WebIDL rejects non-finite values
/// with a TypeError before the IndexSizeError check for negative radii.
pub(crate) fn canvas_context_create_radial_gradient_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "createRadialGradient") {
        return;
    }
    let Some(CanvasContextRadialGradientArgs { r0, r1, .. }) = webidl::parse_args(scope, &args)
    else {
        return;
    };
    if r0 < 0.0 || r1 < 0.0 {
        webidl::throw_dom_exception(
            scope,
            "IndexSizeError",
            &format!(
                "The {} provided is less than 0.",
                if r0 < 0.0 { "r0" } else { "r1" }
            ),
        );
        return;
    }
    let gradient = create_canvas_gradient(scope, args.this());
    rv.set(gradient.into());
}

fn create_canvas_gradient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let relevant_context = canvas_context_relevant_context(scope, context)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, relevant_context);
    moli_webapi::canvas_gradient::build(scope)
}

pub(crate) fn canvas_context_measure_text_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_canvas_context_receiver(scope, args.this(), "measureText") {
        return;
    }
    let Some(parsed) = webidl::parse_args::<CanvasContextMeasureTextArgs>(scope, &args) else {
        return;
    };
    let font = context_string_slot(scope, args.this(), CANVAS_CONTEXT_FONT_SLOT)
        .unwrap_or_else(|| DEFAULT_FONT.to_owned());
    let baseline = canvas_text_baseline(scope, args.this());
    let (actual_bounding_box_ascent, actual_bounding_box_descent) =
        measure_text_vertical_bounds(&parsed.text, &font, baseline);
    let declaration = CanvasTextMetricsDeclaration {
        width: measure_text_width(&parsed.text, &font),
        actual_bounding_box_ascent,
        actual_bounding_box_descent,
    };
    let relevant_context = canvas_context_relevant_context(scope, args.this())
        .unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    let Ok(metrics) = declaration.bind(target_scope) else {
        return;
    };
    rv.set(metrics.into());
}

pub(super) fn canvas_context_relevant_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Context>> {
    // Adoption changes ownerDocument, but the context keeps its original realm.
    context.get_creation_context(scope).or_else(|| {
        canvas_owner_from_context(scope, context)
            .and_then(|canvas| crate::native_bridge::node_relevant_context(scope, canvas))
    })
}

pub(crate) fn canvas_context_create_image_data_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let dimensions = if args.length() == 1 {
        let Some(parsed) =
            webidl::parse_args::<CanvasContextCreateImageDataSourceArgs>(scope, &args)
        else {
            return;
        };
        image_data_dimensions_from_object(scope, parsed.source)
    } else {
        image_data_width_height_from_webidl_args(scope, &args)
    };
    let Some((width, height)) = dimensions else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    let relevant_context = canvas_context_relevant_context(scope, args.this())
        .unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    if let Some(image_data) = build_image_data_object(target_scope, width, height) {
        rv.set(image_data.into());
    } else {
        rv.set(v8::undefined(target_scope).into());
    }
}

pub(crate) fn canvas_context_put_image_data_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(canvas) = canvas_owner_from_context(scope, args.this()) else {
        return;
    };
    let (image_data, dx, dy, dirty_rect) = if args.length() >= 7 {
        let Some(parsed) = webidl::parse_args::<CanvasContextPutImageDataDirtyArgs>(scope, &args)
        else {
            return;
        };
        let dirty_rect = moli_canvas::ImageDataRect::new(
            parsed.dirty_x,
            parsed.dirty_y,
            parsed.dirty_width,
            parsed.dirty_height,
        );
        (parsed.image_data, parsed.dx, parsed.dy, Some(dirty_rect))
    } else if args.length() == 3 {
        let Some(parsed) = webidl::parse_args::<CanvasContextPutImageDataArgs>(scope, &args) else {
            return;
        };
        (parsed.image_data, parsed.dx, parsed.dy, None)
    } else {
        throw_type_error(scope, "No matching putImageData overload.");
        return;
    };
    let Some((source_width, source_height)) = image_data_dimensions_from_object(scope, image_data)
    else {
        return;
    };
    let Some(bytes) = image_data_bytes_from_object(scope, image_data) else {
        return;
    };

    let dirty_rect = dirty_rect.unwrap_or_else(|| {
        moli_canvas::ImageDataRect::new(0, 0, source_width as i32, source_height as i32)
    });

    let _ = with_canvas_like_pixels_mut(scope, canvas, true, |pixels, width, height| {
        blit_image_data(
            pixels,
            width,
            height,
            &bytes,
            source_width,
            source_height,
            dx,
            dy,
            dirty_rect,
        );
    });
}

pub(crate) fn canvas_context_get_image_data_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasContextGetImageDataArgs>(scope, &args) else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    let rect = moli_canvas::ImageDataRect::new(parsed.sx, parsed.sy, parsed.sw, parsed.sh);
    let (width, height) = (rect.width(), rect.height());
    if width == 0 || height == 0 {
        webidl::throw_index_size_error(scope);
        return;
    }
    if byte_len(width, height).is_none() {
        webidl::throw_index_size_error(scope);
        rv.set(v8::undefined(scope).into());
        return;
    }
    let bytes = if let Some(canvas) = canvas_owner_from_context(scope, args.this()) {
        if !canvas_like_origin_clean(scope, canvas) {
            webidl::throw_dom_exception(scope, "SecurityError", "Canvas is not origin-clean.");
            return;
        }
        canvas_like_pixels_copy(scope, canvas)
            .map(|(pixels, canvas_width, canvas_height)| {
                extract_image_data(&pixels, canvas_width, canvas_height, rect)
            })
            .unwrap_or_else(|| blank_image_data(width, height))
    } else {
        blank_image_data(width, height)
    };
    let relevant_context = canvas_context_relevant_context(scope, args.this())
        .unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    let image_data = build_image_data_object_with_bytes(target_scope, width, height, bytes)
        .or_else(|| build_image_data_object(target_scope, width, height));
    let Some(image_data) = image_data else {
        rv.set(v8::undefined(target_scope).into());
        return;
    };
    rv.set(image_data.into());
}

fn image_data_width_height_from_webidl_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(u32, u32)> {
    let parsed = webidl::parse_args::<CanvasContextCreateImageDataSizeArgs>(scope, args)?;
    let width = image_data_dimension_from_long(scope, parsed.sw)?;
    let height = image_data_dimension_from_long(scope, parsed.sh)?;
    if byte_len(width, height).is_none() {
        webidl::throw_index_size_error(scope);
        return None;
    }
    Some((width, height))
}

fn image_data_dimension_from_long(scope: &mut v8::PinScope<'_, '_>, value: i32) -> Option<u32> {
    if value == 0 || value == i32::MIN {
        webidl::throw_index_size_error(scope);
        return None;
    }
    Some(value.unsigned_abs())
}

fn normalized_draw_image_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    source_width: f64,
    source_height: f64,
) -> Option<DrawImageBlit> {
    // A negative extent grows the rectangle toward decreasing coordinates.
    // The pixel order within the resulting rectangle is unchanged.
    let normalize = |[x, y, w, h]: [f64; 4]| {
        [
            if w < 0.0 { x + w } else { x },
            if h < 0.0 { y + h } else { y },
            w.abs(),
            h.abs(),
        ]
    };
    let mut arg = |index| {
        canvas_unrestricted_double_arg(scope, args, index, "CanvasRenderingContext2D.drawImage")
    };
    let full = [0.0, 0.0, source_width, source_height];
    let (source, dest) = match args.length() {
        9.. => (
            [arg(1)?, arg(2)?, arg(3)?, arg(4)?],
            [arg(5)?, arg(6)?, arg(7)?, arg(8)?],
        ),
        5.. => (full, [arg(1)?, arg(2)?, arg(3)?, arg(4)?]),
        3.. => (full, [arg(1)?, arg(2)?, source_width, source_height]),
        _ => return None,
    };
    let [sx, sy, sw, sh] = normalize(source);
    let [dx, dy, dw, dh] = normalize(dest);
    DrawImageBlit::new(sx, sy, sw, sh, dx, dy, dw, dh)
}

fn blank_image_data(width: u32, height: u32) -> Vec<u8> {
    vec![0; byte_len(width, height).unwrap_or(0)]
}
