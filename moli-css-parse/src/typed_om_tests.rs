//! Verify that CSSOM parsing and native Typed OM projection agree.
use std::ops::ControlFlow;
use style::typed_om::{NumericValue, TypedValue};

struct Projection {
    css_text: String,
    values: Option<Vec<TypedValue>>,
}

fn parse(name: &str, text: &str) -> Option<Projection> {
    cssparser::Parser::new(text).next().ok()?;
    let parsed = style::moli_declaration_block::with_detached_style_context(|context| {
        crate::ParsedCssomProperty::parse(name, text, false, context)
    })?;
    let mut items = Vec::new();
    let _ = parsed.visit_specified_items(&mut |item| {
        items.push(item.reify());
        ControlFlow::Continue(())
    });
    Some(Projection {
        css_text: parsed.value()?,
        values: if items.is_empty() {
            None
        } else {
            items.into_iter().collect()
        },
    })
}

fn native_values(parsed: Projection) -> Vec<TypedValue> {
    parsed.values.expect("typed values")
}

#[test]
fn native_column_count_numbers_reify_without_changing_range_validation() {
    use style::typed_om::{NumericValue, TypedValue};

    crate::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [("1", 1.0), ("2", 2.0), ("12", 12.0)] {
        let parsed = parse("column-count", source).unwrap();
        assert!(matches!(
            parsed.values.unwrap().as_slice(),
            [TypedValue::Numeric(NumericValue::Unit(value))]
                if value.unit_str() == "number" && value.value == expected
        ));
    }
    for source in [
        "calc(0)",
        "calc(-3.14)",
        "calc(3.14)",
        "calc(2 + 3)",
        "min(2, 3)",
    ] {
        let parsed = parse("column-count", source).unwrap();
        assert!(matches!(
            parsed.values.unwrap().as_slice(),
            [TypedValue::Numeric(_)]
        ));
    }
    for source in ["auto", "AUTO", "\\61 uto"] {
        let parsed = parse("column-count", source).unwrap();
        assert!(matches!(
            parsed.values.unwrap().as_slice(),
            [TypedValue::Keyword(value)] if value.0 == "auto"
        ));
    }
    for source in ["0", "-1", "1.5", "none", "2px", "50%", "1 2"] {
        assert!(parse("column-count", source).is_none());
    }
}

#[test]
fn native_font_palette_builtin_keywords_leave_named_palettes_opaque() {
    use style::typed_om::TypedValue;

    crate::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [
        ("normal", "normal"),
        ("NORMAL", "normal"),
        ("light", "light"),
        ("LIGHT", "light"),
        ("dark", "dark"),
        ("d\\61rk", "dark"),
    ] {
        let parsed = parse("font-palette", source).unwrap();
        assert_eq!(parsed.css_text, expected);
        assert!(matches!(
            parsed.values.unwrap().as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected
        ));
    }
    for source in [
        "--foo",
        "--Fóo",
        "--normal",
        "--foo\\2e bar",
        "--foo\\20 bar",
    ] {
        let parsed = parse("font-palette", source).unwrap();
        assert!(parsed.values.is_none(), "{source}");
    }
    assert!(parse("font-palette", "Augusta").is_none());
}

#[test]
fn native_font_style_keywords_preserve_angular_and_calculated_values() {
    use style::typed_om::{ToTyped, TypedValue};
    use style::values::computed::font::FontStyle as ComputedFontStyle;

    crate::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [
        ("normal", "normal"),
        ("ITALIC", "italic"),
        ("oblique", "oblique"),
        ("o\\62lique", "oblique"),
        ("oblique 0deg", "normal"),
        ("oblique 14deg", "oblique"),
    ] {
        let parsed = parse("font-style", source).unwrap();
        assert_eq!(parsed.css_text, expected);
        assert!(matches!(
            parsed.values.unwrap().as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected
        ));
    }
    for source in [
        "oblique 23deg",
        "oblique -10deg",
        "oblique calc(7deg + 7deg)",
        "oblique calc(0deg)",
        "oblique calc(200deg)",
    ] {
        let parsed = parse("font-style", source).unwrap();
        assert!(parsed.values.is_none(), "{source}");
    }
    for (style, keyword) in [
        (ComputedFontStyle::NORMAL, "normal"),
        (ComputedFontStyle::ITALIC, "italic"),
        (ComputedFontStyle::OBLIQUE, "oblique"),
    ] {
        let values = style.to_typed_value_list().unwrap();
        assert!(matches!(values.values.as_slice(),
            [TypedValue::Keyword(value)] if value.0 == keyword));
    }
    for degrees in [-90., -10., 23., 90.] {
        assert!(
            ComputedFontStyle::oblique(degrees)
                .to_typed_value_list()
                .is_none()
        );
    }
}

#[test]
fn native_scoped_names_preserve_decoded_identifiers_and_opaque_lists() {
    use style::typed_om::TypedValue;

    crate::ensure_stylo_browser_compat_prefs();
    for property in ["anchor-scope", "timeline-scope"] {
        for (source, expected) in [
            ("none", "none"),
            ("ALL", "all"),
            ("--a", "--a"),
            ("--A", "--A"),
            ("--é", "--é"),
            ("--foo\\2e bar", "--foo.bar"),
            ("--foo\\20 bar", "--foo bar"),
            ("--foo\\5c bar", "--foo\\bar"),
        ] {
            let parsed = parse(property, source).unwrap();
            assert!(matches!(
                parsed.values.unwrap().as_slice(),
                [TypedValue::Keyword(value)] if value.0 == expected
            ));
        }
        for source in ["--a, --b", "--a, --a", "--A, --a", "--foo\\2e bar, --é"] {
            let parsed = parse(property, source).unwrap();
            assert!(parsed.values.is_none(), "{property}: {source}");
        }
    }
}

#[test]
fn native_font_alternates_reify_keywords_without_exposing_function_arguments() {
    use style::typed_om::TypedValue;

    crate::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [
        ("normal", "normal"),
        ("historical-forms", "historical-forms"),
        ("HISTORICAL-FORMS", "historical-forms"),
        ("h\\69storical-forms", "historical-forms"),
    ] {
        let parsed = parse("font-variant-alternates", source).unwrap();
        assert_eq!(parsed.css_text, expected);
        assert!(matches!(
            parsed.values.unwrap().as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected
        ));
    }
    for source in [
        "stylistic(foo)",
        "styleset(foo, bar)",
        "character-variant(foo, bar)",
        "swash(foo)",
        "ornaments(foo)",
        "annotation(foo)",
        "historical-forms swash(foo)",
        "swash(foo) historical-forms",
        "swash(foo) annotation(bar)",
    ] {
        let parsed = parse("font-variant-alternates", source).unwrap();
        assert!(parsed.values.is_none(), "{source}");
    }
}

#[test]
fn native_default_keywords_reify_while_compound_values_remain_opaque() {
    use style::typed_om::TypedValue;

    crate::ensure_stylo_browser_compat_prefs();
    for (property, keyword, compound) in [
        ("counter-increment", "none", "chapter 3"),
        ("counter-reset", "none", "chapter 3"),
        ("counter-set", "none", "chapter 3"),
        ("quotes", "none", "\"a\" \"b\""),
        ("font-feature-settings", "normal", "\"kern\" 1"),
        ("font-variation-settings", "normal", "\"wght\" 400"),
        ("font-variant-alternates", "normal", "swash(foo)"),
        ("font-language-override", "normal", "\"ENG\""),
        ("transition-property", "none", "width"),
    ] {
        for source in [
            keyword.to_owned(),
            keyword.to_ascii_uppercase(),
            format!("\\6e {}", &keyword[1..]),
        ] {
            let parsed =
                parse(property, &source).unwrap_or_else(|| panic!("valid {property}: {source}"));
            assert_eq!(parsed.css_text, keyword);
            let values = parsed.values.unwrap();
            assert!(
                matches!(values.as_slice(),
                [TypedValue::Keyword(value)] if value.0 == keyword),
                "{property}: {source}"
            );
        }
        let parsed =
            parse(property, compound).unwrap_or_else(|| panic!("valid {property}: {compound}"));
        assert!(parsed.values.is_none(), "{property}: {compound}");
    }
}
