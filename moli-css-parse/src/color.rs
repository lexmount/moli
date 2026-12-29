//! CSS color parsing helpers shared by HTML and CSS observable surfaces.

use crate::device::with_initial_css_context;
use cssparser::Parser;
use style::{
    color::{AbsoluteColor, ColorSpace},
    moli_declaration_block::with_detached_style_context,
    parser::Parse,
    values::{
        computed::Color as ComputedColor,
        specified::color::{Color, ColorScheme, ColorSchemeFlags},
    },
};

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

/// Parse a CSS color and return clipped, unpremultiplied sRGB bytes.
///
/// This is the shared lower-level form used by protocol surfaces that must
/// preserve alpha instead of applying HTML `<input type=color>`'s opaque
/// serialization.
pub fn parse_css_color_to_srgb_bytes(value: &str) -> Option<[u8; 4]> {
    let color = parse_specified_color(value)?;
    let computed = color
        .to_computed_color(None)
        .or_else(|_| compute_color_with_initial_values(&color))
        .ok()?;
    Some(absolute_srgb_bytes(
        computed.resolve_to_absolute(&AbsoluteColor::BLACK),
    ))
}

fn compute_color_with_initial_values(color: &Color) -> Result<ComputedColor, ()> {
    with_initial_css_context(|context| color.to_computed_color(Some(context)))
}

/// Resolve a canvas paint color at assignment time. Absolute colors do not
/// need an element style lookup. A canvas without a foreground uses black.
pub fn parse_canvas_color(
    value: &str,
    foreground: impl FnOnce() -> Option<AbsoluteColor>,
) -> Option<AbsoluteColor> {
    let color = parse_specified_color(value)?.to_computed_color(None).ok()?;
    if let Some(absolute) = color.as_absolute() {
        return Some(*absolute);
    }
    Some(color.resolve_to_absolute(&foreground().unwrap_or(AbsoluteColor::BLACK)))
}

/// Parse the CSS `color-scheme` grammar and return its known-scheme flags.
///
/// A successful value with no flags is the valid `normal` keyword. Custom
/// schemes are preserved by Stylo's validation but do not set a known flag.
pub fn parse_css_color_scheme_flags(value: &str) -> Option<ColorSchemeFlags> {
    with_detached_style_context(|context| {
        Parser::new(value)
            .parse_entirely(|input| ColorScheme::parse(context, input))
            .ok()
    })
    .map(|scheme| scheme.bits)
}

/// Check a complete CSS color without requiring an element to resolve currentColor.
pub fn is_valid_css_color(value: &str) -> bool {
    parse_specified_color(value).is_some()
}

/// Parse a specified color while retaining unresolved color functions and keywords.
pub fn parse_specified_color(value: &str) -> Option<Color> {
    with_detached_style_context(|context| {
        Parser::new(value)
            .parse_entirely(|input| Color::parse(context, input))
            .ok()
    })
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
        let no_foreground = || panic!("unexpected foreground lookup");
        let p3 = parse_canvas_color("color(display-p3 1 0 0 / 0.1234567)", no_foreground).unwrap();
        assert_eq!(p3.color_space, ColorSpace::DisplayP3);
        assert_eq!(*p3.raw_components(), [1.0, 0.0, 0.0, 0.1234567]);
        let mix =
            parse_canvas_color("color-mix(in srgb, red 50%, blue 50%)", no_foreground).unwrap();
        assert_eq!(absolute_srgb_bytes(mix), [128, 0, 128, 255]);
        for value in [
            "CanvasText",
            "light-dark(red, blue)",
            "oklch(invalid)",
            "rgb(1, 2, 3, 1, 0)",
            "rgb(50%, 0, 0)",
            "#💚",
        ] {
            assert_eq!(parse_canvas_color(value, no_foreground), None, "{value}");
        }
    }

    #[test]
    fn canvas_currentcolor_uses_the_foreground_or_defaults_to_black() {
        for (value, expected) in [
            ("currentcolor", [255, 255, 255, 255]),
            (r"\63 urrentcolor", [255, 255, 255, 255]),
            (
                "color-mix(in srgb, currentcolor 50%, red 50%)",
                [255, 128, 128, 255],
            ),
        ] {
            let color = parse_canvas_color(value, || Some(AbsoluteColor::WHITE)).unwrap();
            assert_eq!(absolute_srgb_bytes(color), expected, "{value}");
        }
        assert_eq!(
            parse_canvas_color("currentColor", || None),
            Some(AbsoluteColor::BLACK)
        );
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
            ("MenuText", [0, 0, 0, 255]),
            (r"active\42 order", [169, 169, 169, 255]),
        ] {
            assert!(
                matches!(parse_specified_color(value), Some(Color::System(_))),
                "{value}"
            );
            assert_eq!(
                parse_css_color_to_srgb_bytes(value),
                Some(expected),
                "{value}"
            );
        }
        assert!(matches!(
            parse_specified_color("visitedtext"),
            Some(Color::System(_))
        ));
        assert_eq!(parse_css_color_to_srgb_bytes("NotMenuText"), None);
        for value in [
            "red",
            "currentcolor",
            "light-dark(CanvasText, red)",
            "CanvasText red",
        ] {
            assert!(
                !matches!(parse_specified_color(value), Some(Color::System(_))),
                "{value}"
            );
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
    fn css_color_layers_composite_with_blend_modes() {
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
}
