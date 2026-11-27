use super::*;
use style::{
    color::{AbsoluteColor, ColorFlags, ColorSpace},
    values::specified::Color,
};
use style_traits::ToCss;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSColorValue, enumerable)]
struct ParseDeclaration {
    #[webapi(static_method, callback = parse, length = 1)]
    parse: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSColorValue.parse")]
struct ParseArgs {
    #[webidl(required, converter = "usv_string")]
    css_text: String,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    ParseDeclaration::initialize_template(scope, template);
}

fn parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(ParseArgs { css_text }) = webidl::parse_args::<ParseArgs>(scope, &args) else {
        return;
    };
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let Some(color) = moli_css_parse::parse_specified_color(&css_text) else {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS color");
        return;
    };
    let result = match color {
        Color::CurrentColor | Color::System(_) => Some(values::keyword_value(
            scope,
            color.to_css_string().to_ascii_lowercase(),
        )),
        _ => {
            let absolute = match &color {
                Color::Absolute(value) => Some(value.color),
                color => color
                    .to_computed_color(None)
                    .ok()
                    .and_then(|value| value.as_absolute().copied()),
            };
            if let Some(absolute) = absolute {
                reify_absolute(scope, absolute, &css_text)
            } else {
                Some(values::style_value_from_text(
                    scope,
                    &color.to_css_string(),
                    false,
                ))
            }
        }
    };
    if let Some(object) = result {
        rv.set(object.into());
    }
}

fn reify_absolute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    absolute: AbsoluteColor,
    authored: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    use ColorSpace::*;
    let function = match absolute.color_space {
        Srgb if absolute.flags.contains(ColorFlags::IS_LEGACY_SRGB) || authored_rgb(authored) => {
            Some(ColorFunction::Rgb)
        }
        Hsl => Some(ColorFunction::Hsl),
        Hwb => Some(ColorFunction::Hwb),
        Lab => Some(ColorFunction::Lab),
        Lch => Some(ColorFunction::Lch),
        Oklab => Some(ColorFunction::OkLab),
        Oklch => Some(ColorFunction::OkLch),
        _ => None,
    };
    let [c0, c1, c2, alpha] = absolute.raw_components().map(f64::from);
    let channels = match function {
        Some(ColorFunction::Rgb) => {
            let rgb = |channel| {
                let channel: f64 = channel * 255.0;
                if absolute.flags.contains(ColorFlags::IS_LEGACY_SRGB) {
                    channel.round()
                } else {
                    channel
                }
            };
            [
                (rgb(c0), "number"),
                (rgb(c1), "number"),
                (rgb(c2), "number"),
            ]
        }
        Some(ColorFunction::Hsl | ColorFunction::Hwb) => {
            [(c0, "deg"), (c1, "percent"), (c2, "percent")]
        }
        Some(ColorFunction::Lab) => [(c0, "percent"), (c1, "number"), (c2, "number")],
        Some(ColorFunction::Lch) => [(c0, "percent"), (c1 / 1.5, "percent"), (c2, "deg")],
        Some(ColorFunction::OkLab) => [(c0 * 100.0, "percent"), (c1, "number"), (c2, "number")],
        Some(ColorFunction::OkLch) => [
            (c0 * 100.0, "percent"),
            (c1 * 250.0, "percent"),
            (c2, "deg"),
        ],
        None => [
            (c0 * 100.0, "percent"),
            (c1 * 100.0, "percent"),
            (c2 * 100.0, "percent"),
        ],
    };
    let [(c0, u0), (c1, u1), (c2, u2)] = channels;
    let component = |scope: &mut v8::PinScope<'s, '_>, value, unit: &str, missing| {
        if absolute.flags.contains(missing) {
            values::keyword_value(scope, "none".to_owned())
        } else {
            values::unit_value(scope, value, unit.to_owned())
        }
    };
    let red = component(scope, c0, u0, ColorFlags::C0_IS_NONE);
    let green = component(scope, c1, u1, ColorFlags::C1_IS_NONE);
    let blue = component(scope, c2, u2, ColorFlags::C2_IS_NONE);
    let alpha = component(scope, alpha * 100.0, "percent", ColorFlags::ALPHA_IS_NONE);
    let channels = [red.into(), green.into(), blue.into()];
    if let Some(function) = function {
        let [first, second, third] = channels;
        return bind_color(scope, function, [first, second, third, alpha.into()]);
    }
    let space = values::keyword_value(scope, absolute.color_space.to_css_string());
    predefined::bind(scope, space, &channels, alpha)
}

fn authored_rgb(authored: &str) -> bool {
    matches!(
        Parser::new(authored).next(),
        Ok(Token::Function(name))
            if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba")
    )
}
