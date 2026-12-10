//! CSS color parsing helpers shared by HTML and CSS observable surfaces.

use crate::device::with_initial_css_context;
use cssparser::Parser;
use style::values::serialize_specified_dimension;
use style::{
    color::{AbsoluteColor, ColorFlags, ColorSpace},
    context::QuirksMode,
    custom_properties::AttrTaint,
    parser::{Parse, ParserContext},
    stylesheets::{CssRuleType, Origin, UrlExtraData},
    values::{
        computed::Color as ComputedColor,
        specified::color::{Color, ColorScheme, ColorSchemeFlags, SystemColor},
    },
};
use style_traits::{CssWriter, ParsingMode, ToCss};

/// Parse a Canvas color with HTML-compatible serialization. Preserve modern
/// color spaces, and resolve `currentcolor` at assignment time against the
/// canvas element's computed color (or black for an OffscreenCanvas).
pub fn parse_css_color_for_canvas(value: &str, current_color: Option<&str>) -> Option<CanvasColor> {
    let specified = parse_specified_color(value)?;
    let current = current_color
        .and_then(parse_specified_color)
        .and_then(|color| absolute_color(color, &AbsoluteColor::BLACK))
        .unwrap_or(AbsoluteColor::BLACK);
    Some(CanvasColor {
        absolute: absolute_color(specified, &current)?,
    })
}

/// Canvas retains the parsed color independently from its CSS serialization.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasColor {
    pub absolute: AbsoluteColor,
}

impl CanvasColor {
    pub fn serialize(&self) -> String {
        let mut color = self.absolute;
        let missing_components = color.flags.intersects(
            ColorFlags::C0_IS_NONE
                | ColorFlags::C1_IS_NONE
                | ColorFlags::C2_IS_NONE
                | ColorFlags::ALPHA_IS_NONE,
        );
        if color.flags.contains(ColorFlags::IS_LEGACY_SRGB) && !missing_components {
            let [red, green, blue, alpha] = absolute_srgb_bytes(color);
            if color.alpha == 1.0 {
                return format!("#{red:02x}{green:02x}{blue:02x}");
            }
            if color.alpha == f32::from(alpha) / 255.0 {
                return color.to_css_string();
            }
            return format!("rgba({red}, {green}, {blue}, {})", color.alpha);
        }

        let alpha = color.alpha();
        // Use Stylo for the color components and serialize modern alpha at its
        // required six-decimal precision.
        color.alpha = 1.0;
        color
            .flags
            .remove(ColorFlags::IS_LEGACY_SRGB | ColorFlags::ALPHA_IS_NONE);
        let css = if missing_components
            && matches!(color.color_space, ColorSpace::Hsl | ColorSpace::Hwb)
        {
            let name = match color.color_space {
                ColorSpace::Hsl => "hsl",
                _ => "hwb",
            };
            // A relative HSL color with negative saturation needs relative
            // syntax to keep that saturation on reparse.
            let origin = if color.color_space == ColorSpace::Hsl
                && color.c1().is_some_and(|saturation| saturation < 0.0)
            {
                "from black "
            } else {
                ""
            };
            format!(
                "{name}({origin}{} {} {})",
                serialize_hsl_hwb_component(color.c0(), ""),
                serialize_hsl_hwb_component(color.c1(), "%"),
                serialize_hsl_hwb_component(color.c2(), "%")
            )
        } else {
            color.to_css_string()
        };

        with_modern_color_alpha(css, alpha)
    }
}

fn with_modern_color_alpha(mut css: String, alpha: Option<f32>) -> String {
    if alpha != Some(1.0) {
        css.pop();
        css.push_str(" / ");
        if let Some(alpha) = alpha {
            let rounded = (f64::from(alpha) * 1_000_000.0).round() / 1_000_000.0;
            css.push_str(&rounded.to_string());
        } else {
            css.push_str("none");
        }
        css.push(')');
    }
    css
}

fn serialize_hsl_hwb_component(component: Option<f32>, unit: &str) -> String {
    let Some(value) = component else {
        return "none".to_owned();
    };
    if !value.is_finite() {
        let mut css = String::new();
        serialize_specified_dimension(value, unit, true, &mut CssWriter::new(&mut css))
            .expect("writing CSS to a String succeeds");
        return css;
    }
    if unit == "%" {
        // Stylo stores HSL and HWB percentages on a 0–100 scale.
        let rounded = (f64::from(value) * 100_000.0).round() / 100_000.0;
        return format!("{rounded}%");
    }
    value.to_css_string()
}

/// Parse a CSS color and serialize its opaque sRGB channels as lowercase
/// `#rrggbb`.
///
/// This matches the HTML-compatible value mode of `<input type=color>`:
/// alpha is discarded, out-of-gamut channels are clipped during sRGB
/// serialization, `currentcolor` resolves to black, and system colors use the
/// headless Servo light palette.
pub fn parse_css_color_to_opaque_srgb_hex(value: &str) -> Option<String> {
    let [red, green, blue, _alpha] = parse_css_color_to_srgb_bytes(value)?;
    Some(format!("#{red:02x}{green:02x}{blue:02x}"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorWellSpace {
    #[default]
    LimitedSrgb,
    DisplayP3,
}

impl ColorWellSpace {
    pub fn from_attribute(value: Option<&str>) -> Self {
        if value.is_some_and(|value| value.eq_ignore_ascii_case("display-p3")) {
            Self::DisplayP3
        } else {
            Self::LimitedSrgb
        }
    }

    pub fn keyword(self) -> &'static str {
        match self {
            Self::LimitedSrgb => "limited-srgb",
            Self::DisplayP3 => "display-p3",
        }
    }
}

pub fn serialize_color_well_value(value: &str, space: ColorWellSpace, alpha: bool) -> String {
    if space == ColorWellSpace::LimitedSrgb && !alpha {
        return parse_css_color_to_opaque_srgb_hex(value).unwrap_or_else(|| "#000000".to_owned());
    }

    let color = parse_css_color_to_absolute(value).unwrap_or(AbsoluteColor::BLACK);
    let mut serialized_color = match space {
        ColorWellSpace::LimitedSrgb => {
            let [red, green, blue, alpha] =
                absolute_srgb_bytes(color).map(|component| f32::from(component) / 255.0);
            AbsoluteColor::new(ColorSpace::Srgb, red, green, blue, alpha)
        }
        ColorWellSpace::DisplayP3 => {
            let mut opacity = if alpha {
                color.alpha().unwrap_or(0.0)
            } else {
                1.0
            };
            if color.is_legacy_syntax() {
                // Legacy colors have an 8-bit alpha channel before conversion.
                opacity = (opacity * 255.0).round() / 255.0;
            }
            let converted = color.to_color_space(ColorSpace::DisplayP3);
            AbsoluteColor::new(
                ColorSpace::DisplayP3,
                converted.c0().unwrap_or(0.0),
                converted.c1().unwrap_or(0.0),
                converted.c2().unwrap_or(0.0),
                opacity,
            )
        }
    };
    let opacity = serialized_color.alpha();
    serialized_color.alpha = 1.0;
    with_modern_color_alpha(serialized_color.to_css_string(), opacity)
}

/// Parse a CSS color and return clipped, unpremultiplied sRGB bytes.
///
/// This is the shared lower-level form used by protocol surfaces that must
/// preserve alpha instead of applying HTML `<input type=color>`'s opaque
/// serialization.
pub fn parse_css_color_to_srgb_bytes(value: &str) -> Option<[u8; 4]> {
    let absolute = parse_css_color_to_absolute(value)?;
    Some(absolute_srgb_bytes(absolute))
}

/// Parse without clipping RGB coordinates, so a native color-managed consumer
/// can choose its own destination color space and storage precision.
/// Contextual colors use the initial CSS property values.
pub fn parse_css_color_to_absolute(value: &str) -> Option<AbsoluteColor> {
    let color = parse_specified_color(value)?;
    let computed = color
        .to_computed_color(None)
        .or_else(|_| compute_color_with_initial_values(&color))
        .ok()?;
    Some(computed.resolve_to_absolute(&AbsoluteColor::BLACK))
}

fn compute_color_with_initial_values(color: &Color) -> Result<ComputedColor, ()> {
    with_initial_css_context(|context| color.to_computed_color(Some(context)))
}

fn absolute_color(color: Color, current: &AbsoluteColor) -> Option<AbsoluteColor> {
    let computed = match color {
        Color::System(_) => compute_color_with_initial_values(&color),
        _ => color.to_computed_color(None),
    }
    .ok()?;
    Some(computed.resolve_to_absolute(current))
}

/// Parse a context-independent CSS color and retain its color space and alpha.
/// Colors requiring an owner foreground or theme cannot be computed here.
pub fn parse_absolute_css_color(value: &str) -> Option<AbsoluteColor> {
    let color = parse_specified_color(value)?.to_computed_color(None).ok()?;
    color.as_absolute().copied()
}

/// Check whether the entire value is a CSS system-color keyword.
pub fn is_css_system_color_keyword(value: &str) -> bool {
    parse_system_color(value).is_some()
}

/// Resolve a CSS system-color keyword through the headless Servo light
/// palette.
pub fn css_system_color_srgb(value: &str) -> Option<(u8, u8, u8)> {
    let color = Color::System(parse_system_color(value)?);
    let computed = compute_color_with_initial_values(&color).ok()?;
    let [red, green, blue, _alpha] = absolute_srgb_bytes(*computed.as_absolute()?);
    Some((red, green, blue))
}

fn parse_system_color(value: &str) -> Option<SystemColor> {
    Parser::new(value).parse_entirely(SystemColor::parse).ok()
}

/// Parse the CSS `color-scheme` grammar and return its known-scheme flags.
///
/// A successful value with no flags is the valid `normal` keyword. Custom
/// schemes are preserved by Stylo's validation but do not set a known flag.
pub fn parse_css_color_scheme_flags(value: &str) -> Option<ColorSchemeFlags> {
    let url_data = UrlExtraData::from(url::Url::parse("about:blank").ok()?);
    let context = ParserContext::new(
        Origin::Author,
        &url_data,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        AttrTaint::default(),
    );
    let input = value;
    Parser::new(input)
        .parse_entirely(|input| ColorScheme::parse(&context, input))
        .ok()
        .map(|scheme| scheme.bits)
}

/// Check a complete CSS color without requiring an element to resolve currentColor.
pub fn is_valid_css_color(value: &str) -> bool {
    parse_specified_color(value).is_some()
}

/// Parse a specified color while retaining unresolved color functions and keywords.
pub fn parse_specified_color(value: &str) -> Option<Color> {
    let url_data = UrlExtraData::from(url::Url::parse("about:blank").ok()?);
    let context = ParserContext::new(
        Origin::Author,
        &url_data,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        AttrTaint::default(),
    );
    let input = value;
    Parser::new(input)
        .parse_entirely(|input| Color::parse(&context, input))
        .ok()
}

fn absolute_srgb_bytes(color: AbsoluteColor) -> [u8; 4] {
    color
        .to_color_space(ColorSpace::Srgb)
        .raw_components()
        .map(|component| (component * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use style_traits::ToCss;

    #[test]
    fn absolute_colors_preserve_space_and_alpha_without_an_owner() {
        let p3 = parse_absolute_css_color("color(display-p3 1 0 0 / 0.1234567)").unwrap();
        assert_eq!(p3.color_space, ColorSpace::DisplayP3);
        assert_eq!(*p3.raw_components(), [1.0, 0.0, 0.0, 0.1234567]);
        let mix = parse_absolute_css_color("color-mix(in srgb, red 50%, blue 50%)").unwrap();
        assert_eq!(absolute_srgb_bytes(mix), [128, 0, 128, 255]);
        for value in [
            "currentcolor",
            "\\63 urrentcolor",
            "color-mix(in srgb, currentcolor 50%, red 50%)",
            "CanvasText",
            "rgb(from AccentColor r g b)",
            "light-dark(red, blue)",
            "oklch(invalid)",
            "rgb(1, 2, 3, 1, 0)",
            "rgb(50%, 0, 0)",
            "#💚",
        ] {
            assert_eq!(parse_absolute_css_color(value), None, "{value}");
        }
    }

    #[test]
    fn color_mix_normalizes_boundary_weights() {
        // CSS Color 5 no longer rejects a zero-sum mix. The frozen WPT
        // snapshot predates this rule and the percentage serialization update.
        for (value, expected) in [
            ("color-mix(in srgb, red 0%, blue 0%)", [128, 0, 128, 0]),
            ("color-mix(in srgb, red 0%)", [255, 0, 0, 0]),
            (
                "color-mix(in srgb, red 0%, lime 0%, blue 0%)",
                [64, 64, 128, 0],
            ),
            (
                "color-mix(in srgb, red calc(-10%), blue 0%)",
                [128, 0, 128, 0],
            ),
            (
                "color-mix(in srgb, red 1e-40%, blue 1e-40%)",
                [128, 0, 128, 0],
            ),
            (
                "color-mix(in srgb, color(srgb 0.2 0 0) 0%, color(srgb 0.6 0 0) 0%, color(srgb none 1 0) 100%)",
                [102, 255, 0, 255],
            ),
            (
                "color-mix(in srgb, red 60%, lime, blue 50%)",
                [139, 0, 116, 255],
            ),
            (
                "color-mix(in srgb, red calc(60%), lime, blue 50%)",
                [139, 0, 116, 255],
            ),
            ("color-mix(in srgb, red 25%, blue 25%)", [128, 0, 128, 128]),
        ] {
            assert_eq!(
                parse_css_color_to_srgb_bytes(value),
                Some(expected),
                "{value}"
            );
        }
        for (value, expected) in [
            (
                "color-mix(contrast-color(blue) 100%, purple)",
                "color-mix(contrast-color(blue) 100%, purple 0%)",
            ),
            (
                "color-mix(in srgb, red 60%, lime, blue 50%)",
                "color-mix(in srgb, red 60%, lime 0%, blue 50%)",
            ),
            (
                "color-mix(in srgb, red calc(60%), lime, blue 50%)",
                "color-mix(in srgb, red calc(60%), lime, blue 50%)",
            ),
            (
                "color-mix(in srgb, red 75%, blue 75%)",
                "color-mix(in srgb, red, blue)",
            ),
            (
                "color-mix(in srgb, red 25%, blue 25%)",
                "color-mix(in srgb, red 25%, blue 25%)",
            ),
        ] {
            assert_eq!(
                parse_specified_color(value).unwrap().to_css_string(),
                expected
            );
        }
        assert!(parse_specified_color("color-mix(in srgb, red -1%, blue)").is_none());
        assert!(parse_specified_color("color-mix(in srgb, red 101%, blue)").is_none());

        let current_color_mix =
            parse_css_color_for_canvas("color-mix(in srgb, currentcolor 0%, blue 0%)", Some("red"))
                .unwrap();
        assert_eq!(
            absolute_srgb_bytes(current_color_mix.absolute),
            [128, 0, 128, 0]
        );
    }

    #[test]
    fn canvas_colors_preserve_alpha_and_color_space() {
        for (value, expected) in [
            ("red", "#ff0000"),
            ("rgb(1, 2, 3)", "#010203"),
            ("hsl(120deg 100% 50%)", "#00ff00"),
            ("transparent", "rgba(0, 0, 0, 0)"),
            ("rgba(255, 0, 0, 0.5)", "rgba(255, 0, 0, 0.5)"),
            ("color(display-p3 1 0 0)", "color(display-p3 1 0 0)"),
        ] {
            assert_eq!(
                parse_css_color_for_canvas(value, None)
                    .map(|color| color.serialize())
                    .as_deref(),
                Some(expected)
            );
        }
        assert_eq!(
            parse_css_color_for_canvas("currentcolor", Some("rgb(1, 2, 3)"))
                .map(|color| color.serialize())
                .as_deref(),
            Some("#010203")
        );
        assert_eq!(
            parse_css_color_for_canvas("currentcolor", None)
                .map(|color| color.serialize())
                .as_deref(),
            Some("#000000")
        );
        for invalid in [
            "",
            "red green",
            "rgb(1,2,3,0.5,1)",
            "rgba(1,2,3,NaN)",
            "#ggg",
            "inherit",
            "var(--color)",
        ] {
            assert_eq!(parse_css_color_for_canvas(invalid, None), None, "{invalid}");
        }
    }

    #[test]
    fn css_colors_convert_to_opaque_srgb_hex() {
        for (value, expected) in [
            ("#fff", "#ffffff"),
            ("crimson", "#dc143c"),
            ("rgb(1,1,1,0.2)", "#010101"),
            ("hsl(150deg 100 53.5)", "#12ff88"),
            ("color(display-p3 .5 0 0)", "#8c0000"),
            ("color(display-p3 1 0 0)", "#ff0000"),
            ("transparent", "#000000"),
            ("currentColor", "#000000"),
            ("ActiveBorder", "#a9a9a9"),
        ] {
            assert_eq!(
                parse_css_color_to_opaque_srgb_hex(value).as_deref(),
                Some(expected),
                "{value}"
            );
        }
        assert_eq!(parse_css_color_to_opaque_srgb_hex("inherit"), None);
        assert_eq!(parse_css_color_to_opaque_srgb_hex("not-a-color"), None);
    }

    #[test]
    fn css_colors_preserve_alpha_in_srgb_bytes() {
        assert_eq!(
            parse_css_color_to_srgb_bytes("#11223380"),
            Some([0x11, 0x22, 0x33, 0x80])
        );
        assert_eq!(
            parse_css_color_to_srgb_bytes("rgba(255, 0, 0, 0.25)"),
            Some([255, 0, 0, 64])
        );
        assert_eq!(parse_css_color_to_srgb_bytes("not-a-color"), None);
    }

    #[test]
    fn system_color_keyword_parsing_matches_palette_lookup() {
        for (value, expected) in [
            ("MenuText", (0, 0, 0)),
            (r"active\42 order", (169, 169, 169)),
        ] {
            assert!(is_css_system_color_keyword(value), "{value}");
            assert_eq!(css_system_color_srgb(value), Some(expected), "{value}");
        }
        for value in [
            "red",
            "currentcolor",
            "light-dark(CanvasText, red)",
            "CanvasText red",
        ] {
            assert!(!is_css_system_color_keyword(value), "{value}");
            assert_eq!(css_system_color_srgb(value), None, "{value}");
        }
    }

    #[test]
    fn css_color_functions_resolve_against_initial_values() {
        for (value, expected) in [
            ("rgb(from AccentColor r g b / .5)", [0, 102, 204, 128]),
            ("color-mix(in srgb, AccentColor, red)", [128, 51, 102, 255]),
            ("light-dark(AccentColor, white)", [0, 102, 204, 255]),
            (
                "rgb(from AccentColor calc(r + 16) calc(g - 2) b / calc(.25 + .25))",
                [16, 100, 204, 128],
            ),
            (
                "color-mix(in srgb, AccentColor, currentcolor)",
                [0, 51, 102, 255],
            ),
        ] {
            assert_eq!(
                parse_css_color_to_srgb_bytes(value),
                Some(expected),
                "{value}"
            );
        }
    }

    #[test]
    fn css_color_layers_composite_with_blend_modes_and_current_color() {
        for (value, expected) in [
            (
                "color-layers(rgb(255 0 0 / .5), rgb(0 0 255 / .5))",
                [170, 0, 85, 191],
            ),
            (
                "color-layers(rgb(0 0 255 / .5), color(display-p3 1 0 0))",
                [128, 0, 128, 255],
            ),
            (
                "color-layers(multiply, color(srgb 1 .5 .25), color(srgb .25 .5 1))",
                [64, 64, 64, 255],
            ),
            (
                "color-layers(screen, color(srgb 1 .5 .25), color(srgb .25 .5 1))",
                [255, 191, 255, 255],
            ),
            (
                "color-layers(transparent, color-layers(AccentColor, white), red)",
                [0, 102, 204, 255],
            ),
        ] {
            assert_eq!(
                parse_css_color_to_srgb_bytes(value),
                Some(expected),
                "{value}"
            );
        }

        let layered = |value, current| {
            parse_css_color_for_canvas(value, Some(current))
                .expect("layered color resolves with the current color")
                .absolute
        };
        let mixed = layered("color-layers(rgb(255 0 0 / .5), currentcolor)", "blue");
        assert_eq!(mixed.raw_components(), &[0.5, 0.0, 0.5, 1.0]);

        let non_separable = layered("color-layers(color, red, currentcolor)", "blue");
        assert!((non_separable.components.0 - 11.0 / 30.0).abs() < 0.00001);
        assert!(non_separable.components.1.abs() < 0.00001);
        assert!(non_separable.components.2.abs() < 0.00001);
    }

    #[test]
    fn color_scheme_flags_use_stylo_grammar() {
        assert_eq!(
            parse_css_color_scheme_flags("normal"),
            Some(ColorSchemeFlags::empty())
        );
        assert_eq!(
            parse_css_color_scheme_flags("light dark"),
            Some(ColorSchemeFlags::LIGHT | ColorSchemeFlags::DARK)
        );
        assert_eq!(
            parse_css_color_scheme_flags("BLUE light"),
            Some(ColorSchemeFlags::LIGHT)
        );
        assert_eq!(
            parse_css_color_scheme_flags("only light"),
            Some(ColorSchemeFlags::ONLY | ColorSchemeFlags::LIGHT)
        );
        for invalid in ["", "light,dark", "light, dark", "only"] {
            assert_eq!(parse_css_color_scheme_flags(invalid), None, "{invalid}");
        }
    }
    #[test]
    fn absolute_canvas_color_retains_out_of_gamut_channels_and_alpha() {
        let color = super::parse_css_color_to_absolute("color(display-p3 1 0 0 / 0.5)")
            .unwrap()
            .to_color_space(style::color::ColorSpace::Srgb);
        assert!(color.components.0 > 1.0);
        assert!(color.components.1 < 0.0);
        assert!(color.components.2 < 0.0);
        assert_eq!(color.alpha, 0.5);
        let p3 = color.to_color_space(style::color::ColorSpace::DisplayP3);
        assert!((p3.components.0 - 1.0).abs() < 0.00001);
        assert!(p3.components.1.abs() < 0.00001);
        assert!(p3.components.2.abs() < 0.00001);
        let color = parse_css_color_for_canvas("color(srgb 1 0 0 / 0.123456)", None).unwrap();
        assert!((color.absolute.alpha - 0.123456).abs() < 0.0000001);
    }
}
