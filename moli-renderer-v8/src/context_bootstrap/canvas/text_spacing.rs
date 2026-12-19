use crate::util::{get_private_value, set_private_value, v8_string};
use moli_webapi::canvas_context_values::{
    CANVAS_CONTEXT_LETTER_SPACING_SLOT, CANVAS_CONTEXT_WORD_SPACING_SLOT,
};
use style::values::specified::length::{LengthUnit, NoCalcLength};
use style_traits::ToCss;

macro_rules! spacing_property {
    ($get:ident, $set:ident, $name:literal, $slot:ident) => {
        pub(in crate::context_bootstrap) fn $get<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(value) = get_private_value(scope, args.this(), $slot) {
                rv.set(value);
            }
        }

        pub(in crate::context_bootstrap) fn $set<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            let Some(value) = crate::webidl::dom_string_property_value(
                scope,
                args.get(0),
                "CanvasRenderingContext2D",
                $name,
            ) else {
                return;
            };
            if let Some(length) = spacing_length(&value)
                && let Some(value) = v8_string(scope, &length.to_css_string())
            {
                set_private_value(scope, args.this(), $slot, value.into());
            }
        }
    };
}

spacing_property!(
    letter_getter,
    letter_setter,
    "letterSpacing",
    CANVAS_CONTEXT_LETTER_SPACING_SLOT
);
spacing_property!(
    word_getter,
    word_setter,
    "wordSpacing",
    CANVAS_CONTEXT_WORD_SPACING_SLOT
);

fn spacing_length(raw: &str) -> Option<NoCalcLength> {
    let mut parser = cssparser::Parser::new(raw);
    let cssparser::Token::Dimension { value, unit, .. } = parser.next().ok()? else {
        return None;
    };
    let length = NoCalcLength::new(LengthUnit::from_str(unit).ok()?, *value);
    parser.expect_exhausted().ok()?;
    length.unitless_value().is_finite().then_some(length)
}

fn spacing_pixels(raw: &str, font: &str) -> f64 {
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
        Em | Rem | Ic | Ric => moli_canvas::font_size_px(font),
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

pub(super) fn run<'a, 's>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    text: &'a str,
    font: &str,
) -> moli_canvas::TextRun<'a> {
    let mut spacing = |slot| {
        get_private_value(scope, context, slot).map_or(0.0, |value| {
            spacing_pixels(&value.to_rust_string_lossy(scope), font)
        })
    };
    moli_canvas::TextRun::new(
        text,
        spacing(CANVAS_CONTEXT_LETTER_SPACING_SLOT),
        spacing(CANVAS_CONTEXT_WORD_SPACING_SLOT),
    )
}
