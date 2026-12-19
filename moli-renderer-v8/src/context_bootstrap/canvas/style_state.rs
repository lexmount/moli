//! Native Canvas color, shadow and text attributes shared across contexts.

use std::str::FromStr;

use super::*;
use crate::util::{get_private_object, get_private_value, set_private_value, v8str};
use crate::webidl;
use moli_canvas::FontVariantCaps;
use moli_webapi::canvas_context_values::{
    CANVAS_CONTEXT_DIRECTION_SLOT, CANVAS_CONTEXT_FONT_KERNING_SLOT,
    CANVAS_CONTEXT_FONT_STRETCH_SLOT, CANVAS_CONTEXT_FONT_VARIANT_CAPS_SLOT,
    CANVAS_CONTEXT_LANG_SLOT, CANVAS_CONTEXT_LETTER_SPACING_SLOT,
    CANVAS_CONTEXT_TEXT_RENDERING_SLOT, CANVAS_CONTEXT_WORD_SPACING_SLOT,
    OFFSCREEN_CANVAS_INHERITED_RTL_SLOT,
};
use moli_webapi_declare::{WebApiValue, web_api_object_target};
use style::values::specified::length::{LengthUnit, NoCalcLength};
use style_traits::ToCss;

pub(super) use moli_webapi::canvas_context_values::{
    COLOR_CHANNELS, COLOR_SERIALIZATION, CanvasStyleColor,
};

pub(super) fn context_style_channels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    slot: &str,
) -> [f32; 4] {
    let color = get_private_object(scope, context, slot).expect("native color is initialized");
    let channels = get_private_value(scope, color, COLOR_CHANNELS)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .expect("native color has immutable channels");
    std::array::from_fn(|index| {
        channels
            .get_index(scope, index as u32)
            .and_then(|value| value.number_value(scope))
            .expect("native color channel is a number") as f32
    })
}

pub(super) enum CanvasPaint {
    Solid([f32; 4]),
    Gradient(Box<super::gradient::GradientSnapshot>),
    Pattern(Box<super::pattern::PatternSnapshot>),
}

impl moli_canvas::PixelSource for CanvasPaint {
    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        match self {
            Self::Solid(color) => *color,
            Self::Gradient(gradient) => moli_canvas::PixelSource::sample(gradient.as_ref(), x, y),
            Self::Pattern(pattern) => moli_canvas::PixelSource::sample(pattern.as_ref(), x, y),
        }
    }

    fn alpha_mode(&self) -> moli_canvas::AlphaMode {
        match self {
            Self::Solid(_) | Self::Gradient(_) => moli_canvas::AlphaMode::Straight,
            Self::Pattern(_) => moli_canvas::AlphaMode::Premultiplied,
        }
    }
}

pub(super) fn context_paint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    slot: &str,
    alpha: f32,
) -> Option<CanvasPaint> {
    let context = web_api_object_target(scope, context).expect("validated Canvas paint receiver");
    let object = get_private_object(scope, context, slot).expect("initialized Canvas style");
    if web_api_interfaces::CanvasGradient::is_instance(scope, object) {
        let data = super::state::canvas_gradient_state(scope, object);
        let transform = super::state::canvas_path_state(scope, context)
            .borrow()
            .transform();
        let space = super::settings::Canvas2dSettings::for_context(scope, context).color_space;
        return Some(CanvasPaint::Gradient(Box::new(
            data.borrow().snapshot(space, transform, alpha),
        )));
    }
    if web_api_interfaces::CanvasPattern::is_instance(scope, object) {
        let data = super::state::canvas_pattern_state(scope, object);
        let transform = super::state::canvas_path_state(scope, context)
            .borrow()
            .transform();
        let space = super::settings::Canvas2dSettings::for_context(scope, context).color_space;
        let filter =
            if get_private_value(scope, context, CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT)
                .is_none_or(|value| value.boolean_value(scope))
            {
                moli_canvas::ScaleFilter::Bilinear
            } else {
                moli_canvas::ScaleFilter::Nearest
            };
        let snapshot = data.borrow_mut().snapshot(space, transform, filter, alpha);
        if snapshot.is_none() {
            crate::util::throw_range_error(
                scope,
                "Unable to allocate Canvas pattern color conversion",
            );
        }
        return snapshot.map(|snapshot| CanvasPaint::Pattern(Box::new(snapshot)));
    }
    let mut color = context_style_channels(scope, context, slot);
    color[3] *= alpha;
    Some(CanvasPaint::Solid(color))
}

enum PaintStyleValue<'s> {
    Object(v8::Local<'s, v8::Object>),
    Color(String),
}

fn is_paint_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    [
        web_api_interfaces::CanvasGradient::DESCRIPTOR,
        web_api_interfaces::CanvasPattern::DESCRIPTOR,
    ]
    .iter()
    .any(|interface| interface.is_instance(scope, object))
}

impl<'s> webidl::WebIdlConverter<'s> for PaintStyleValue<'s> {
    type Options = ();
    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _options: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && is_paint_object(scope, object)
        {
            return Ok(Self::Object(object));
        }
        Ok(Self::Color(
            webidl::convert::<webidl::DomString>(scope, value, context)?.0,
        ))
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasFillStrokeStyles")]
struct PaintStyleArgs<'s> {
    #[webidl(with=paint_style_arg)]
    value: PaintStyleValue<'s>,
}

fn paint_style_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<PaintStyleValue<'s>, webidl::WebIdlError> {
    webidl::convert::<PaintStyleValue>(
        scope,
        args.get(index),
        webidl::Context::argument("CanvasFillStrokeStyles", (index + 1) as usize),
    )
}

fn paint_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context =
        web_api_object_target(scope, args.this()).expect("generated Canvas style receiver");
    let Some(parsed) = webidl::parse_args::<PaintStyleArgs>(scope, &args) else {
        return;
    };
    let slot = args.data().to_rust_string_lossy(scope);
    match parsed.value {
        PaintStyleValue::Object(object) => {
            if web_api_interfaces::CanvasPattern::is_instance(scope, object)
                && !super::state::canvas_pattern_state(scope, object)
                    .borrow()
                    .origin_clean()
                && let Some(canvas) =
                    super::backing_store::canvas_owner_from_context(scope, context)
            {
                super::backing_store::set_canvas_origin_clean(scope, canvas, false);
            }
            set_private_value(scope, context, &slot, object.into());
        }
        PaintStyleValue::Color(raw) => {
            if let Some(color) = super::helpers::canonical_canvas_color(scope, context, &raw)
                && let Some(color) = color.to_v8_value(scope)
            {
                set_private_value(scope, context, &slot, color);
            }
        }
    }
}

macro_rules! style_state_declaration {
    ($name:ident, $interface:path) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = $interface, enumerable)]
        struct $name {
            #[webapi(accessor_property = "fillStyle", getter = color_getter, setter = paint_setter, data = v8str(scope, CANVAS_CONTEXT_FILL_STYLE_SLOT))]
            fill_style: (),
            #[webapi(accessor_property = "strokeStyle", getter = color_getter, setter = paint_setter, data = v8str(scope, CANVAS_CONTEXT_STROKE_STYLE_SLOT))]
            stroke_style: (),
            #[webapi(accessor_property, getter = filters::filter_getter, setter = filters::filter_setter)]
            filter: (),
            #[webapi(accessor_property = "shadowBlur", getter = shadow_blur_getter, setter = shadow_blur_setter)]
            shadow_blur: (),
            #[webapi(accessor_property = "shadowColor", getter = color_getter, setter = color_setter, data = v8str(scope, CANVAS_CONTEXT_SHADOW_COLOR_SLOT))]
            shadow_color: (),
            #[webapi(accessor_property = "shadowOffsetX", getter = shadow_offset_x_getter, setter = shadow_offset_x_setter)]
            shadow_offset_x: (),
            #[webapi(accessor_property = "shadowOffsetY", getter = shadow_offset_y_getter, setter = shadow_offset_y_setter)]
            shadow_offset_y: (),
            #[webapi(accessor_property = "letterSpacing", getter = letter_spacing_getter, setter = spacing_setter, data = v8str(scope, CANVAS_CONTEXT_LETTER_SPACING_SLOT))]
            letter_spacing: (),
            #[webapi(accessor_property = "wordSpacing", getter = word_spacing_getter, setter = spacing_setter, data = v8str(scope, CANVAS_CONTEXT_WORD_SPACING_SLOT))]
            word_spacing: (),
            #[webapi(accessor_property = "fontKerning", getter = font_kerning_getter, setter = font_kerning_setter)]
            font_kerning: (),
            #[webapi(accessor_property = "fontStretch", getter = font_stretch_getter, setter = font_stretch_setter)]
            font_stretch: (),
            #[webapi(accessor_property = "fontVariantCaps", getter = font_variant_caps_getter, setter = font_variant_caps_setter)]
            font_variant_caps: (),
            #[webapi(accessor_property = "textRendering", getter = text_rendering_getter, setter = text_rendering_setter)]
            text_rendering: (),
            #[webapi(accessor_property, getter = lang_getter, setter = lang_setter)]
            lang: (),
            #[webapi(accessor_property, getter = direction_getter, setter = direction_setter)]
            direction: (),
            #[webapi(accessor_property = "textAlign", getter = text_align_getter, setter = text_align_setter)]
            text_align: (),
            #[webapi(accessor_property = "textBaseline", getter = text_baseline_getter, setter = text_baseline_setter)]
            text_baseline: (),
        }
    };
}

style_state_declaration!(
    CanvasStyleStateDeclaration,
    web_api_interfaces::CanvasRenderingContext2D
);
style_state_declaration!(
    OffscreenStyleStateDeclaration,
    web_api_interfaces::OffscreenCanvasRenderingContext2D
);

pub(crate) fn install_canvas_style_state_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface: &str,
) {
    match interface {
        "CanvasRenderingContext2D" => {
            CanvasStyleStateDeclaration::initialize_prototype_template(scope, prototype)
        }
        "OffscreenCanvasRenderingContext2D" => {
            OffscreenStyleStateDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => unreachable!("only 2D contexts have drawing attributes"),
    }
}

macro_rules! state_getter {
    ($name:ident, $slot:ident) => {
        fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            let context =
                web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
            rv.set(
                get_private_value(scope, context, $slot)
                    .expect("native drawing state is initialized"),
            );
        }
    };
}

state_getter!(shadow_blur_getter, CANVAS_CONTEXT_SHADOW_BLUR_SLOT);
state_getter!(shadow_offset_x_getter, CANVAS_CONTEXT_SHADOW_OFFSET_X_SLOT);
state_getter!(shadow_offset_y_getter, CANVAS_CONTEXT_SHADOW_OFFSET_Y_SLOT);
state_getter!(lang_getter, CANVAS_CONTEXT_LANG_SLOT);
state_getter!(letter_spacing_getter, CANVAS_CONTEXT_LETTER_SPACING_SLOT);
state_getter!(word_spacing_getter, CANVAS_CONTEXT_WORD_SPACING_SLOT);

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasShadowStyles")]
struct ShadowNumberArgs {
    #[webidl(default = f64::NAN, converter = "unrestricted_double")]
    value: f64,
}

macro_rules! number_setter {
    ($name:ident, $slot:ident, $nonnegative:expr) => {
        fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            let context =
                web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
            let Some(ShadowNumberArgs { value }) = webidl::parse_args(scope, &args) else {
                return;
            };
            if value.is_finite() && (!$nonnegative || value >= 0.0) {
                let value = v8::Number::new(scope, value);
                set_private_value(scope, context, $slot, value.into());
            }
        }
    };
}

number_setter!(shadow_blur_setter, CANVAS_CONTEXT_SHADOW_BLUR_SLOT, true);
number_setter!(
    shadow_offset_x_setter,
    CANVAS_CONTEXT_SHADOW_OFFSET_X_SLOT,
    false
);
number_setter!(
    shadow_offset_y_setter,
    CANVAS_CONTEXT_SHADOW_OFFSET_Y_SLOT,
    false
);

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D")]
struct StringArgs {
    #[webidl(default = "undefined".to_owned(), converter = "dom_string")]
    value: String,
}

fn color_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let slot = args.data().to_rust_string_lossy(scope);
    let color = get_private_object(scope, context, &slot).expect("native color is initialized");
    if is_paint_object(scope, color) {
        rv.set(color.into());
        return;
    }
    rv.set(
        get_private_value(scope, color, COLOR_SERIALIZATION).expect("native color is serialized"),
    );
}

fn color_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let Some(StringArgs { value }) = webidl::parse_args(scope, &args) else {
        return;
    };
    if let Some(color) = super::helpers::canonical_canvas_color(scope, context, &value) {
        let slot = args.data().to_rust_string_lossy(scope);
        if let Some(color) = color.to_v8_value(scope) {
            set_private_value(scope, context, &slot, color);
        }
    }
}

#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum TextAlign {
    Start,
    End,
    Left,
    Right,
    Center,
}

#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum TextBaseline {
    Top,
    Hanging,
    Middle,
    Alphabetic,
    Ideographic,
    Bottom,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasTextDrawingStyles.lang")]
struct LanguageArgs {
    #[webidl(converter = "raw", default = webidl::DomString16("undefined".encode_utf16().collect()))]
    value: webidl::DomString16,
}

fn lang_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let Some(LanguageArgs { value }) = webidl::parse_args(scope, &args) else {
        return;
    };
    if let Some(value) = value.to_v8_value(scope) {
        set_private_value(scope, context, CANVAS_CONTEXT_LANG_SLOT, value);
    }
}

fn spacing_length(raw: &str) -> Option<NoCalcLength> {
    let mut parser = cssparser::Parser::new(raw);
    let cssparser::Token::Dimension { value, unit, .. } = parser.next().ok()? else {
        return None;
    };
    let length = NoCalcLength::new(LengthUnit::from_str(unit).ok()?, *value);
    parser.expect_exhausted().ok()?;
    length.unitless_value().is_finite().then_some(length)
}

fn spacing_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let Some(StringArgs { value }) = webidl::parse_args(scope, &args) else {
        return;
    };
    if let Some(length) = spacing_length(&value) {
        let slot = args.data().to_rust_string_lossy(scope);
        set_string(scope, context, &slot, &length.to_css_string());
    }
}

fn spacing_pixels(raw: &str, font: moli_canvas::BitmapFont) -> f64 {
    if raw == "0px" {
        return 0.0;
    }
    let Some(length) = spacing_length(raw) else {
        return 0.0;
    };
    if let Some(px) = length.to_px_if_absolute() {
        return f64::from(px.clamp(f32::MIN, f32::MAX));
    }
    // Resolve against the active canvas font at use time, including after
    // save/restore. Canvas has no line box, viewport or query container.
    use LengthUnit::*;
    let unit = length.length_unit();
    let basis = match unit {
        Em | Rem | Ic | Ric => font.size_px(),
        Ch | Rch => moli_canvas::measure_text_width("0", font),
        Ex | Rex | Cap | Rcap => {
            let sample = if matches!(unit, Ex | Rex) { "x" } else { "H" };
            let (ascent, descent) = moli_canvas::measure_text_vertical_bounds(
                sample,
                font,
                moli_canvas::TextBaseline::Alphabetic,
            );
            ascent + descent
        }
        _ => 0.0,
    };
    f64::from(length.unitless_value()) * basis
}

pub(super) fn text_run<'a, 's>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    text: &'a str,
    font: moli_canvas::BitmapFont,
) -> super::text::CanvasText<'a> {
    let context = web_api_object_target(scope, context).expect("validated Canvas receiver");
    let caps = get_private_value(scope, context, CANVAS_CONTEXT_FONT_VARIANT_CAPS_SLOT)
        .and_then(|value| value.to_rust_string_lossy(scope).parse().ok())
        .unwrap_or_default();
    let mut spacing = |slot| {
        let value =
            get_private_value(scope, context, slot).expect("native drawing state is initialized");
        spacing_pixels(&value.to_rust_string_lossy(scope), font)
    };
    let style = super::text::Style {
        font,
        caps,
        letter_spacing: spacing(CANVAS_CONTEXT_LETTER_SPACING_SLOT),
        word_spacing: spacing(CANVAS_CONTEXT_WORD_SPACING_SLOT),
    };
    super::text::CanvasText::new(scope, context, text, style)
}

#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum TextDirection {
    Inherit,
    Ltr,
    Rtl,
}

#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum FontKerning {
    Auto,
    Normal,
    None,
}

#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
enum FontStretch {
    UltraCondensed,
    ExtraCondensed,
    Condensed,
    SemiCondensed,
    Normal,
    SemiExpanded,
    Expanded,
    ExtraExpanded,
    UltraExpanded,
}

#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "camelCase")]
enum TextRendering {
    Auto,
    OptimizeSpeed,
    OptimizeLegibility,
    GeometricPrecision,
}

fn inherited_rtl<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) -> bool {
    let Some(canvas) = super::backing_store::canvas_owner_from_context(scope, context) else {
        return false;
    };
    if let Some(value) = get_private_value(scope, canvas, OFFSCREEN_CANVAS_INHERITED_RTL_SLOT) {
        return value.is_true();
    }
    let Ok((runtime, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, canvas)
    else {
        return false;
    };
    moli_selector::html_directionality(unsafe { &*runtime }.dom_host(), handle)
        == moli_selector::CssDirection::Rtl
}

/// Distance from the left edge of the advance to the text alignment point.
pub(super) fn text_anchor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    width: f64,
) -> f64 {
    let context = web_api_object_target(scope, context).expect("validated Canvas receiver");
    let align = get_private_value(scope, context, CANVAS_CONTEXT_TEXT_ALIGN_SLOT)
        .and_then(|value| value.to_rust_string_lossy(scope).parse().ok())
        .unwrap_or(TextAlign::Start);
    match align {
        TextAlign::Left => 0.0,
        TextAlign::Right => width,
        TextAlign::Center => width * 0.5,
        TextAlign::Start | TextAlign::End => {
            let rtl = match get_private_value(scope, context, CANVAS_CONTEXT_DIRECTION_SLOT)
                .and_then(|value| value.to_rust_string_lossy(scope).parse().ok())
                .unwrap_or(TextDirection::Inherit)
            {
                TextDirection::Ltr => false,
                TextDirection::Rtl => true,
                TextDirection::Inherit => inherited_rtl(scope, context),
            };
            if matches!(align, TextAlign::Start) == rtl {
                width
            } else {
                0.0
            }
        }
    }
}

macro_rules! text_enum_accessors {
    ($ty:ty, $slot:ident, $getter:ident, $setter:ident) => {
        state_getter!($getter, $slot);

        fn $setter<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            enum_setter::<$ty>(scope, args, $slot);
        }
    };
}

text_enum_accessors!(
    TextDirection,
    CANVAS_CONTEXT_DIRECTION_SLOT,
    direction_getter,
    direction_setter
);
text_enum_accessors!(
    TextAlign,
    CANVAS_CONTEXT_TEXT_ALIGN_SLOT,
    text_align_getter,
    text_align_setter
);
text_enum_accessors!(
    TextBaseline,
    CANVAS_CONTEXT_TEXT_BASELINE_SLOT,
    text_baseline_getter,
    text_baseline_setter
);
text_enum_accessors!(
    FontKerning,
    CANVAS_CONTEXT_FONT_KERNING_SLOT,
    font_kerning_getter,
    font_kerning_setter
);
text_enum_accessors!(
    FontStretch,
    CANVAS_CONTEXT_FONT_STRETCH_SLOT,
    font_stretch_getter,
    font_stretch_setter
);
text_enum_accessors!(
    FontVariantCaps,
    CANVAS_CONTEXT_FONT_VARIANT_CAPS_SLOT,
    font_variant_caps_getter,
    font_variant_caps_setter
);
text_enum_accessors!(
    TextRendering,
    CANVAS_CONTEXT_TEXT_RENDERING_SLOT,
    text_rendering_getter,
    text_rendering_setter
);

fn enum_setter<'s, T: FromStr + Into<&'static str>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    slot: &'static str,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let Some(StringArgs { value }) = webidl::parse_args(scope, &args) else {
        return;
    };
    // WebIDL enum attribute setters ignore unknown tokens, after ToString.
    // Conversion exceptions still propagate through the generated argument parser.
    if let Ok(value) = value.parse::<T>() {
        set_string(scope, context, slot, value.into());
    }
}

fn set_string(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Object>,
    slot: &str,
    value: &str,
) {
    if let Some(value) = v8_string(scope, value) {
        set_private_value(scope, context, slot, value.into());
    }
}
