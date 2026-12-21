use crate::detached_css_style::css_style_declaration_exposes_property_name;
use moli_css_parse::{ParsedCssomProperty, style_property_name_for_parsing};
use style::moli_declaration_block::with_detached_style_context;

pub(super) fn css_supports_property_value(property: &str, value: &str) -> bool {
    // A CSSOM setter treats an empty string as removal, not a declaration.
    if value.is_empty() {
        return false;
    }
    if !property.starts_with("--")
        && (property.is_empty()
            || property.contains(char::is_whitespace)
            || property.contains(':')
            || property.contains('\\'))
    {
        return false;
    }

    let canonical;
    let name = if property.starts_with("--") {
        property
    } else {
        canonical = style_property_name_for_parsing(property);
        if !css_style_declaration_exposes_property_name(&canonical) {
            return false;
        }
        &canonical
    };

    crate::style_engine::ensure_stylo_browser_compat_prefs();
    with_detached_style_context(|context| {
        ParsedCssomProperty::parse(name, value, false, context).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::super::css_supports_condition_text;
    use super::css_supports_property_value;

    #[test]
    fn css_supports_preserves_multiline_value_tokens() {
        for (property, value) in [
            ("color", "rgb(\n0 128 0\n)"),
            ("color", "var(--color,\nred)"),
            ("content", "\"a\\\nb\""),
            ("width", "calc(1px +\n2px)"),
            ("font-variation-settings", "\"wght\"\n600"),
            ("--tokens", "a\nb"),
            ("--tokens", "\n"),
            ("--tokens", " \t\r\n\x0c "),
        ] {
            assert!(
                css_supports_property_value(property, value),
                "{property}: {value:?}"
            );
            assert!(super::super::css_supports_condition_text(&format!(
                "({property}: {value})"
            )));
        }
        assert!(!css_supports_property_value("content", "\"a\nb\""));
        assert!(!css_supports_property_value("color", "\n"));
        assert!(!css_supports_property_value("color", "/**/"));
        assert!(!css_supports_property_value("--tokens", ""));
    }

    #[test]
    fn css_supports_preserves_literal_names_and_value_fragment_boundaries() {
        for property in [" color", "color ", "co\\6cor", "color/**/", "--"] {
            assert!(!css_supports_property_value(property, "initial"));
        }
        for (property, value) in [
            ("color", "red; color: blue"),
            ("color", "red !important"),
            ("color", "red !impor\\74 ant"),
            ("font-optical-sizing", "initial !important"),
            ("timeline-trigger", "initial !important"),
            ("--tokens", "value !important"),
            ("--tokens", "a;b"),
        ] {
            assert!(!css_supports_property_value(property, value));
        }
        assert!(css_supports_property_value("COLOR", "red"));
        assert!(css_supports_property_value("content", "\"!important\""));
        assert!(super::super::css_supports_condition_text(
            "(color: red !important)"
        ));
        assert!(!super::super::css_supports_condition_text(
            "(timeline-trigger: initial !important)"
        ));
    }

    #[test]
    fn css_supports_matches_chromium_for_former_gecko_property_gates() {
        for property in crate::chromium_property_surface::FORMER_GECKO_GATED_SUPPORTED_PROPERTIES {
            assert!(
                css_supports_property_value(property, "initial"),
                "Chromium-supported property should accept initial: {property}"
            );
        }
        for property in crate::chromium_property_surface::GECKO_ONLY_UNSUPPORTED_PROPERTIES {
            assert!(
                !css_supports_property_value(property, "initial"),
                "Gecko-only property must stay unsupported: {property}"
            );
        }

        for axis in ["x", "y"] {
            assert!(!css_supports_property_value(
                &format!("mask-position-{axis}"),
                "initial"
            ));
            assert!(css_supports_property_value(
                &format!("-webkit-mask-position-{axis}"),
                "initial"
            ));
        }
    }

    #[test]
    fn css_supports_property_value_uses_pdb_value_fragment_boundaries() {
        assert!(css_supports_property_value("content", r#""a;b""#));
        assert!(!css_supports_property_value("display", "block; color: red"));
        assert!(!css_supports_property_value("display", "block !important"));
        assert!(css_supports_property_value("--feature", "calc(1px + 2px)"));
        assert!(css_supports_property_value("--feature ", "green"));
        assert!(css_supports_property_value("--feature name", "green"));
        assert!(css_supports_property_value("link-parameters", "param(--a"));
        assert!(!css_supports_property_value("--", "initial"));
    }

    #[test]
    fn css_supports_checks_substitutions_and_delimiters_in_the_property_parser() {
        for value in ["[a;b]", "{a;b}", "a/* ; */b", r"a\;b", r"hello\!important"] {
            assert!(css_supports_property_value("--feature", value), "{value}");
        }
        for value in ["", "a;b", "a ! /**/ important", "a !important"] {
            assert!(!css_supports_property_value("--feature", value), "{value}");
        }
        for property in ["top", "--feature"] {
            for value in [
                "env(test 0 1, green)",
                "env(test, env(other, 2px))",
                r"\65 nv(viewport-segment-width 1 0)",
                // CSS.supports parses the argument list before names resolve.
                "env(test1 test2, green)",
                "env(test 0.1, green)",
                "env(test -1, green)",
                "env(test, env(bad -2))",
                r"\65 nv(1)",
                r"v\61 r(bad)",
                "var(--size, 1px)",
            ] {
                assert!(
                    css_supports_property_value(property, value),
                    "{property} {value}"
                );
            }
            for value in [
                "env()",
                "var()",
                "env({name} trailing)",
                "var({--x} trailing)",
            ] {
                assert!(
                    !css_supports_property_value(property, value),
                    "{property} {value}"
                );
            }
        }
    }

    #[test]
    fn css_supports_math_properties_use_stylo_parser() {
        assert!(css_supports_property_value(
            "width",
            "calc(10px + 1vmin + 10%)"
        ));
        assert!(css_supports_property_value(
            "margin-top",
            "clamp(1px,2px,3px)"
        ));
        assert!(css_supports_property_value("tab-size", "calc(2 * 3)"));
        assert!(!css_supports_property_value("width", "calc(7px * up)"));
        assert!(!css_supports_property_value(
            "transform",
            "rotate(calc((0.25turn error)))"
        ));
        assert!(!css_supports_property_value(
            "width",
            "round(nearest, 1px, 1px, 1px)"
        ));
    }

    #[test]
    fn css_supports_color_properties_use_stylo_parser() {
        for property in ["color", "background-color"] {
            assert!(css_supports_property_value(property, "rgb(10 0 0)"));
            assert!(!css_supports_property_value(
                property,
                "rgb(clamp(10, none, 20) 0 0)"
            ));
        }
    }

    #[test]
    fn css_supports_image_set_uses_stylo_parser() {
        assert!(css_supports_property_value(
            "background-image",
            r#"image-set(url("") calc(1x * NaN))"#
        ));
    }

    #[test]
    fn css_supports_background_image_basic_values() {
        assert!(css_supports_property_value("background-image", "none"));
        assert!(css_supports_property_value(
            "background-image",
            r#"url("/plain.png")"#
        ));
    }

    #[test]
    fn css_supports_mask_compat_values_use_narrow_boundary() {
        assert!(css_supports_property_value("-webkit-appearance", "auto"));
        assert!(!css_supports_property_value("-webkit-appearance", "banana"));
        assert!(!css_supports_property_value("-moz-user-select", "none"));
        assert!(!css_supports_property_value("-moz-user-select", "inherit"));
        assert!(css_supports_property_value("mask", "none"));
        assert!(!css_supports_property_value("mask", "banana"));
        assert!(css_supports_property_value("-webkit-mask-repeat", "repeat"));
        assert!(!css_supports_property_value(
            "-webkit-mask-repeat",
            "repeat invalid"
        ));
    }

    #[test]
    fn css_supports_uses_stylo_for_css_wide_keywords() {
        assert!(css_supports_property_value("display", "initial"));
        assert!(css_supports_property_value("color", "revert-rule"));
        assert!(css_supports_property_value("z-index", "revert-rule"));
        assert!(css_supports_property_value("align-content", "inherit"));
        assert!(css_supports_property_value("border-spacing", "inherit"));
        assert!(css_supports_property_value("list-style", "inherit"));
        assert!(css_supports_property_value("outline", "inherit"));
        assert!(css_supports_property_value(
            "text-decoration-color",
            "inherit"
        ));
        assert!(css_supports_property_value(
            "-webkit-align-content",
            "inherit"
        ));
        assert!(css_supports_property_value(
            "-webkit-text-fill-color",
            "inherit"
        ));
        assert!(!css_supports_property_value("-moz-user-select", "inherit"));
        assert!(css_supports_property_value(
            "border-bottom-color",
            "inherit"
        ));
        assert!(!css_supports_property_value("size", "initial"));
        assert!(!css_supports_property_value("page-orientation", "initial"));
    }

    #[test]
    fn css_supports_rejects_outline_color_invert() {
        assert!(!css_supports_property_value("outline-color", "invert"));
        assert!(!css_supports_property_value("outline-color", "InVeRt"));
        assert!(!css_supports_property_value("outline-color", "invert red"));
    }

    #[test]
    fn css_supports_accepts_overflow_overlay_via_cssom_write_path() {
        assert!(css_supports_property_value("overflow-x", "overlay"));
        assert!(css_supports_property_value("overflow", "overlay hidden"));
        assert!(!css_supports_property_value("overflow", "overlay invalid"));
    }

    #[test]
    fn css_supports_text_decoration_compat_uses_cssom_write_path() {
        assert!(css_supports_property_value(
            "text-decoration-line",
            "spelling-error"
        ));
        assert!(css_supports_property_value(
            "text-decoration-line",
            "Grammar-Error"
        ));
        assert!(!css_supports_property_value(
            "text-decoration-line",
            "spelling-error underline"
        ));
        assert!(!css_supports_property_value(
            "text-decoration-style",
            "blink"
        ));
    }

    #[test]
    fn css_supports_rejects_css_wide_keywords_mixed_with_ordinary_values() {
        assert!(!css_supports_property_value(
            "border-spacing",
            "5px inherit"
        ));
        assert!(!css_supports_property_value("margin", "inherit 5px"));
        assert!(!css_supports_property_value("overflow", "inherit scroll"));
    }

    #[test]
    fn css_supports_container_query_properties() {
        assert!(css_supports_property_value("container-type", "normal"));
        assert!(css_supports_property_value("container-type", "size"));
        assert!(css_supports_property_value("container-type", "inline-size"));
        assert!(!css_supports_property_value("container-type", "banana"));

        assert!(css_supports_property_value("container-name", "none"));
        assert!(css_supports_property_value("container-name", "card"));
        assert!(css_supports_property_value("container-name", "--"));
        assert!(css_supports_property_value("container-name", "--foo"));
        assert!(css_supports_property_value("container-name", "-foo"));
        assert!(css_supports_property_value(
            "container-name",
            "card sidebar"
        ));
        assert!(!css_supports_property_value("container-name", ""));
        assert!(!css_supports_property_value("container-name", "-"));
        assert!(!css_supports_property_value("container-name", "-1"));
        assert!(!css_supports_property_value("container-name", "1card"));
        assert!(!css_supports_property_value("container-name", "none card"));
        assert!(!css_supports_property_value(
            "container-name",
            "initial card"
        ));

        assert!(css_supports_property_value("container", "normal"));
        assert!(css_supports_property_value("container", "card"));
        assert!(css_supports_property_value(
            "container",
            "card / inline-size"
        ));
        assert!(css_supports_property_value(
            "container",
            "card sidebar / size"
        ));
        assert!(css_supports_property_value("container", "-- / inline-size"));
        assert!(!css_supports_property_value("container", "/ inline-size"));
        assert!(!css_supports_property_value("container", "- / inline-size"));
        assert!(!css_supports_property_value(
            "container",
            "-1 / inline-size"
        ));
        assert!(!css_supports_property_value("container", "card / banana"));
    }

    #[test]
    fn css_supports_accepts_transform_none() {
        assert!(css_supports_property_value("transform", "none"));
    }

    #[test]
    fn css_supports_uses_the_declaration_grammar_for_webkit_gradients() {
        for value in [
            "-webkit-radial-gradient(1px 2px, 3% 4%, red, blue)",
            "-webkit-radial-gradient(1px 2px, 0% 4%, red, blue)",
            "-webkit-gradient(linear, left top, left bottom, color-stop(calc(0.5 + 0.001 * sign(1em - 1px)), blue))",
            "-webkit-gradient(linear, left top, left bottom, color-stop(calc(50% + 0.001% * sign(1em - 1px)), rebeccapurple))",
        ] {
            assert!(
                css_supports_property_value("background-image", value),
                "{value}"
            );
            assert!(
                css_supports_condition_text(&format!("(background-image: {value})")),
                "{value}"
            );
        }
        for value in [
            "-webkit-radial-gradient(1px 2px, 3% 4% red, blue)",
            "-webkit-radial-gradient(1px 2px, -3% 4%, red, blue)",
            "-webkit-radial-gradient(nonsense, 3% 4%, red, blue)",
            "-webkit-gradient(linear, left top, left bottom, color-stop(calc(bad), blue))",
            "-webkit-gradient(linear, left top, left bottom, color-stop(calc(1em), blue))",
            "-webkit-gradient(linear, left top, left bottom, color-stop(calc(0.5 + 0.001 * sign(1em - 1px)), #xyz))",
        ] {
            assert!(
                !css_supports_property_value("background-image", value),
                "{value}"
            );
            assert!(
                !css_supports_condition_text(&format!("(background-image: {value})")),
                "{value}"
            );
        }
    }

    #[test]
    fn css_supports_uses_cssom_parser_for_exposed_animation_properties() {
        assert!(css_supports_property_value("animation", "1s"));
        assert!(css_supports_property_value(
            "animation",
            "anim paused both reverse 4 1s -3s cubic-bezier(0, -2, 1, 3)"
        ));
        assert!(css_supports_property_value("animation-timeline", "auto"));
        assert!(css_supports_property_value(
            "animation-range-start",
            "normal"
        ));
        assert!(css_supports_property_value("animation-range-end", "normal"));
        assert!(css_supports_property_value(
            "animation-duration",
            "calc(10s + (sign(2cqw - 10px) * 5s))"
        ));
        assert!(css_supports_property_value(
            "animation-iteration-count",
            "calc(10 + (sign(2cqw - 10px) * 5))"
        ));
        assert!(!css_supports_property_value("animation-duration", "-3s"));
        assert!(css_supports_property_value(
            "transition-delay",
            "calc(10s + (sign(2cqw - 10px) * 5s))"
        ));
        assert!(css_supports_property_value(
            "transition-duration",
            "calc(10s + (sign(2cqw - 10px) * 5s))"
        ));
        assert!(!css_supports_property_value("transition-duration", "-3s"));
        assert!(css_supports_property_value(
            "transition-timing-function",
            "steps(sibling-index(), jump-none)"
        ));
        assert!(css_supports_property_value(
            "transition-timing-function",
            "steps(calc(2 * sign(1em - 1000px)), start)"
        ));
        assert!(css_supports_property_value(
            "animation-timing-function",
            "steps(calc(1), jump-none)"
        ));
        assert!(!css_supports_property_value(
            "animation-timing-function",
            "steps(calc(0/0), jump-none)"
        ));
    }

    #[test]
    fn css_supports_uses_stylo_for_exposed_paged_media_properties() {
        assert!(css_supports_property_value("orphans", "2"));
        assert!(css_supports_property_value("widows", "2"));
        assert!(!css_supports_property_value("orphans", "0"));
        assert!(css_supports_property_value("page-break-after", "auto"));
        assert!(css_supports_property_value("page-break-before", "left"));
        assert!(css_supports_property_value("page-break-inside", "avoid"));
        assert!(!css_supports_property_value("page-break-inside", "left"));
    }
}
