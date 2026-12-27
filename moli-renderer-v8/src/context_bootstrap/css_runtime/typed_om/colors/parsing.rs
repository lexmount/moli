use super::*;
use style::{color::ColorFunction, values::specified::Color};
use style_traits::ToCss;

pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_specified<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    color: Color,
) -> Option<v8::Local<'s, v8::Object>> {
    match color {
        Color::CurrentColor | Color::System(_) => Some(values::keyword_value(
            scope,
            color.to_css_string().to_ascii_lowercase(),
        )),
        Color::Absolute(value) => {
            bind_parsed(scope, TypedColor::from_absolute(&value.color, false))
        }
        _ => {
            // Relative rgb() and color(srgb ...) both resolve to modern sRGB.
            // The specified function still distinguishes the two interfaces.
            let rgb =
                matches!(&color, Color::ColorFunction(f) if matches!(**f, ColorFunction::Rgb(..)));
            if let Ok(value) = color.to_computed_color(None)
                && let Some(absolute) = value.as_absolute()
            {
                return bind_parsed(scope, TypedColor::from_absolute(absolute, rgb));
            }
            values::bind(
                scope,
                native_bridge::element::StyleMapValue::Opaque(
                    style::moli_declaration_block::OpaqueValue::color(color),
                ),
                "color",
            )
        }
    }
}

pub(super) fn components<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    channels: [Option<f64>; 4],
    types: [ComponentType; 4],
) -> Option<[v8::Local<'s, v8::Value>; 4]> {
    let mut values = Components::default();
    let mut result = [v8::undefined(scope).into(); 4];
    for ((slot, value), kind) in result.iter_mut().zip(channels).zip(types) {
        *slot = match value {
            None => values::keyword_value(scope, "none".to_owned()),
            Some(value) => values.unit(scope, value, kind)?,
        }
        .into();
    }
    Some(result)
}
