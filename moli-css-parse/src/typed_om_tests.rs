//! Verify that CSSOM parsing and native Typed OM projection agree.
use std::ops::ControlFlow;
use style::typed_om::{NumericValue, TypedValue, UnparsedSegment};
use style_traits::ToCss;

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
fn matching_scroll_snap_axes_reify_as_a_specified_keyword() {
    let scalar = parse("scroll-snap-align", "end end").unwrap();
    assert_eq!(scalar.css_text, "end");
    assert!(matches!(
        scalar.values.unwrap().as_slice(),
        [TypedValue::Keyword(value)] if value.0 == "end"
    ));

    let pair = parse("scroll-snap-align", "end start").unwrap();
    assert_eq!(pair.css_text, "end start");
    assert!(pair.values.is_none());
}

#[test]
fn parsed_border_image_repeat_is_a_pair_even_when_cssom_serializes_one_keyword() {
    for (css, serialized) in [
        ("round", "round"),
        ("round round", "round"),
        ("round space", "round space"),
    ] {
        let pair = parse("border-image-repeat", css).unwrap();
        assert_eq!(pair.css_text, serialized);
        assert!(pair.values.is_none(), "{css}");
    }
}

#[test]
fn corner_radius_reifies_a_specified_scalar() {
    for property in ["border-top-left-radius", "border-start-start-radius"] {
        let scalar = parse(property, "5% 5%").unwrap();
        assert_eq!(scalar.css_text, "5%");
        assert!(matches!(
            scalar.values.unwrap().as_slice(),
            [TypedValue::Numeric(NumericValue::Unit(unit))] if unit.unit_str() == "percent"
        ));

        let pair = parse(property, "5% 7px").unwrap();
        assert_eq!(pair.css_text, "5% 7px");
        assert!(pair.values.is_none());
    }
}

#[test]
fn logical_shorthands_reify_matching_lengths_and_percentages() {
    for property in [
        "margin-block",
        "margin-inline",
        "padding-block",
        "padding-inline",
        "inset-block",
        "inset-inline",
        "scroll-padding-block",
        "scroll-padding-inline",
    ] {
        for (text, unit) in [("3px", "px"), ("20% 20%", "percent")] {
            let scalar = parse(property, text).unwrap();
            assert!(matches!(
                scalar.values.unwrap().as_slice(),
                [TypedValue::Numeric(NumericValue::Unit(value))] if value.unit_str() == unit
            ));
        }
        let pair = parse(property, "3px 20%").unwrap();
        assert_eq!(pair.css_text, "3px 20%");
        assert!(pair.values.is_none());
    }
}

#[test]
fn initial_baseline_shift_interpolates_from_zero() {
    use style::properties::{ComputedValues, style_structs::Font};
    use style::values::animated::{Animate, Context, Procedure, ToAnimatedValue};
    use style::values::computed::{BaselineShift, Length, LengthPercentage};
    let style = ComputedValues::initial_values_with_font_override(Font::initial_values());
    let context = Context { style: &style };
    let initial = style.clone_baseline_shift();
    assert_eq!(initial.to_css_string(), "0px");
    let shift = BaselineShift::Length(LengthPercentage::new_length(Length::new(8.0)));
    let initial = initial.to_animated_value(&context);
    let shift = shift.to_animated_value(&context);
    let midpoint = initial
        .animate(&shift, Procedure::Interpolate { progress: 0.5 })
        .unwrap();
    assert_eq!(
        BaselineShift::from_animated_value(midpoint).to_css_string(),
        "4px"
    );
}

#[test]
fn vertical_align_keeps_typed_scalars_despite_native_shorthand_expansion() {
    for (source, unit) in [("0px", "px"), ("0%", "percent"), ("3em", "em")] {
        let values = native_values(parse("vertical-align", source).unwrap());
        assert!(
            matches!(&values[0], TypedValue::Numeric(NumericValue::Unit(value)) if value.unit_str() == unit),
            "{source}"
        );
    }
    for source in ["baseline", "super", "initial", "inherit", r"\62 aseline"] {
        let values = native_values(parse("vertical-align", source).unwrap());
        assert!(matches!(&values[0], TypedValue::Keyword(_)), "{source}");
    }
    for source in ["calc(0px + 0em)", "calc(0% + 0%)"] {
        let values = native_values(parse("vertical-align", source).unwrap());
        assert!(matches!(&values[0], TypedValue::Numeric(_)), "{source}");
    }
    let compound = parse("vertical-align", "first 2px").unwrap();
    assert!(compound.values.is_none());
    assert!(parse("background", "0px").unwrap().values.is_none());
}

#[test]
fn css_wide_keywords_reify_across_longhands_and_shorthands() {
    for property in [
        "all",
        "width",
        "color",
        "animation-name",
        "margin",
        "margin-inline",
        "background",
        "background-position",
        "border",
    ] {
        for keyword in ["initial", "inherit", "unset", "revert", "revert-layer"] {
            let source = format!("/**/{} /**/", keyword.to_ascii_uppercase());
            let parsed = parse(property, &source).unwrap_or_else(|| panic!("{property}: {source}"));
            let values = native_values(parsed);
            assert_eq!(values.len(), 1, "{property}: {keyword}");
            assert!(
                matches!(&values[0], TypedValue::Keyword(value) if value.0 == keyword),
                "{property}: {keyword}"
            );
        }
    }
    for property in ["all", "margin"] {
        let parsed = parse(property, r"\69 nherit").unwrap();
        assert!(matches!(
            &native_values(parsed)[0], TypedValue::Keyword(value) if value.0 == "inherit"
        ));
    }
    for (property, source) in [
        ("margin", "initial 1px"),
        ("margin", "initial, inherit"),
        ("all", "auto"),
        ("unknown-property", "initial"),
    ] {
        assert!(parse(property, source).is_none());
    }
    for (property, source) in [
        ("margin", "auto"),
        ("background", "none"),
        ("font", "medium serif"),
    ] {
        assert!(parse(property, source).unwrap().values.is_none());
    }
    for (property, source) in [
        ("all", "var(--x, initial)"),
        ("margin", "var(--x, initial)"),
        ("--x", "initial"),
    ] {
        let parsed = parse(property, source).unwrap();
        assert!(matches!(&native_values(parsed)[0], TypedValue::Unparsed(_)));
    }
}

#[test]
fn typed_property_parsing_uses_grammar_and_property_types() {
    for (name, value) in [
        ("width", "10deg"),
        ("margin", "10deg"),
        ("display", "block; color: red"),
        ("width", "1px !important"),
        ("--x", "one; two"),
        ("--x", "!important"),
        ("--x", ""),
        ("--x", "/**/"),
    ] {
        assert!(parse(name, value).is_none(), "{name}: {value}");
    }
    let parsed = parse("width", "0").unwrap();
    let TypedValue::Numeric(NumericValue::Unit(value)) = &native_values(parsed)[0] else {
        panic!("length zero must remain a dimension");
    };
    assert_eq!(value.unit_str(), "px");
    assert_eq!(value.value, 0.0);
    assert_eq!(
        parse("transition-duration", "1s, 2s")
            .unwrap()
            .values
            .unwrap()
            .len(),
        2
    );
    assert!(parse("margin", "1px").unwrap().values.is_none());
    assert!(parse("color", "red").unwrap().values.is_none());
}

#[test]
fn unparsed_projection_retains_empty_nested_and_non_var_fallbacks() {
    let parsed = parse("margin", "calc(1px + var(--x, env(foo, var(--y,))))").unwrap();
    let TypedValue::Unparsed(parts) = &native_values(parsed)[0] else {
        panic!("unparsed shorthand");
    };
    assert!(matches!(&parts[0], UnparsedSegment::String(text) if text == "calc(1px + "));
    let UnparsedSegment::VariableReference(reference) = &parts[1] else {
        panic!("outer reference");
    };
    assert_eq!(reference.variable, "--x");
    assert!(reference.has_fallback);
    assert!(
        matches!(&reference.fallback[0], UnparsedSegment::String(text) if text == " env(foo, ")
    );
    let UnparsedSegment::VariableReference(inner) = &reference.fallback[1] else {
        panic!("inner reference");
    };
    assert!(inner.has_fallback);
    assert!(inner.fallback.is_empty());
    assert!(matches!(&reference.fallback[2], UnparsedSegment::String(text) if text == ")"));
    assert!(matches!(&parts[2], UnparsedSegment::String(text) if text == ")"));
    let TypedValue::Unparsed(eof) = &native_values(parse("--x", "var(--eof").unwrap())[0] else {
        panic!("unparsed value")
    };
    assert!(
        matches!(&eof[0], UnparsedSegment::VariableReference(value) if value.variable == "--eof" && !value.has_fallback)
    );
}

#[test]
fn native_text_size_adjust_reifies_specified_and_computed_percentages() {
    use style::moli_declaration_block::parse_declaration_block;
    use style::properties::{LonghandId, PropertyDeclaration, PropertyDeclarationId};
    use style::servo_arc::Arc;
    use style::typed_om::{NumericValue, ToTyped, TypedValue, TypedValueList};
    use style::values::specified::text::TextSizeAdjust;

    crate::ensure_stylo_browser_compat_prefs();
    let percent = |values: TypedValueList, expected: f32| {
        assert!(matches!(values.values.as_slice(),
            [TypedValue::Numeric(NumericValue::Unit(value))]
                if value.unit_str() == "percent" && (value.value - expected).abs() < 0.0001));
    };
    for (source, expected) in [
        ("0%", 0.0),
        ("3.14%", 314.0 / 100.0),
        ("100%", 100.0),
        ("calc(-3.14%)", 0.0),
        ("calc(50% + 50%)", 100.0),
        ("min(20%, 40%)", 20.0),
        ("max(20%, 40%)", 40.0),
        ("clamp(10%, 50%, 40%)", 40.0),
    ] {
        let block = parse_declaration_block(&format!("text-size-adjust: {source}"));
        let css_text = block.css_text();
        let block = block.into_inner();
        let (declaration, _) = block
            .get(PropertyDeclarationId::Longhand(LonghandId::TextSizeAdjust))
            .unwrap();
        let PropertyDeclaration::TextSizeAdjust(value) = declaration else {
            panic!("expected text-size-adjust");
        };
        assert!(matches!(
            declaration.to_typed_value_list().unwrap().values.as_slice(),
            [TypedValue::Numeric(_)]
        ));
        let TextSizeAdjust::Percentage(percentage) = value else {
            panic!("expected percentage for {source}");
        };
        let computed = percentage.compute().unwrap();
        percent(computed.to_typed_value_list().unwrap(), expected);
        percent(ToTyped::to_typed_value_list(&&computed).unwrap(), expected);
        percent(Box::new(computed).to_typed_value_list().unwrap(), expected);
        percent(Arc::new(computed).to_typed_value_list().unwrap(), expected);
        assert_eq!(
            style::moli_declaration_block::CssDeclarationBlock::new(block).css_text(),
            css_text
        );
    }
    for (source, expected) in [("AUTO", "auto"), ("n\\6fne", "none")] {
        let parsed = parse("text-size-adjust", source).unwrap();
        assert!(matches!(parsed.values.unwrap().as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected));
    }
    for source in ["-3.14%", "10px", "10", "none auto", "10%, 20%"] {
        assert!(parse("text-size-adjust", source).is_none());
    }
    for source in ["calc(10% * sibling-index())", "calc(10% * sibling-count())"] {
        let parsed = parse("text-size-adjust", source).unwrap();
        assert!(parsed.values.is_none(), "{source}");
        let block = parse_declaration_block(&format!("text-size-adjust: {source}")).into_inner();
        let (PropertyDeclaration::TextSizeAdjust(value), _) = block
            .get(PropertyDeclarationId::Longhand(LonghandId::TextSizeAdjust))
            .unwrap()
        else {
            panic!("expected a deferred percentage for {source}");
        };
        assert!(value.to_typed_value_list().is_none());
        let TextSizeAdjust::Percentage(percentage) = value else {
            panic!("expected percentage for {source}");
        };
        assert!(percentage.compute().is_none());
    }
    for (value, expected) in [
        (TextSizeAdjust::Auto, "auto"),
        (TextSizeAdjust::None, "none"),
    ] {
        assert!(
            matches!(value.to_typed_value_list().unwrap().values.as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected)
        );
    }
    assert!(
        matches!(1.0f32.to_typed_value_list().unwrap().values.as_slice(),
        [TypedValue::Numeric(NumericValue::Unit(value))]
            if value.unit_str() == "number" && value.value == 1.0)
    );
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

#[test]
fn logical_border_and_scroll_pairs_reify_only_matching_sides() {
    for axis in ["block", "inline"] {
        for property in [
            format!("border-{axis}-width"),
            format!("scroll-margin-{axis}"),
        ] {
            let scalar = parse(&property, "3px 3px").unwrap();
            assert!(matches!(
                native_values(scalar).as_slice(),
                [TypedValue::Numeric(NumericValue::Unit(unit))] if unit.unit_str() == "px"
            ));
            let pair = parse(&property, "3px 5px").unwrap();
            assert_eq!(pair.css_text, "3px 5px");
            assert!(pair.values.is_none());
        }
        for (kind, keyword, other) in [
            ("width", "thin", "thick"),
            ("style", "solid", "dotted"),
            ("color", "currentcolor", "red"),
        ] {
            let property = format!("border-{axis}-{kind}");
            let scalar = parse(&property, keyword).unwrap();
            assert!(matches!(
                native_values(scalar).as_slice(),
                [TypedValue::Keyword(value)] if value.0 == keyword
            ));
            let text = format!("{keyword} {other}");
            let pair = parse(&property, &text).unwrap();
            assert_eq!(pair.css_text, text);
            assert!(pair.values.is_none());
        }
    }
    for (property, text) in [
        ("border-block", "1px solid"),
        ("border-inline-start", "1px solid"),
        ("overflow", "visible hidden"),
    ] {
        assert!(parse(property, text).unwrap().values.is_none());
    }
}

#[test]
fn scalar_identifiers_preserve_their_spelling_and_compound_boundaries() {
    crate::ensure_stylo_browser_compat_prefs();
    for (property, css, keyword) in [
        ("list-style-type", "none", "none"),
        ("list-style-type", r"Marker\ name", "Marker name"),
        ("text-overflow", "ellipsis", "ellipsis"),
        ("paint-order", "normal", "normal"),
        ("paint-order", "fill", "fill"),
        ("paint-order", "stroke", "stroke"),
        ("paint-order", "markers", "markers"),
    ] {
        let parsed = parse(property, css).unwrap_or_else(|| panic!("valid {property}: {css}"));
        assert!(matches!(
            native_values(parsed).as_slice(),
            [TypedValue::Keyword(value)] if value.0 == keyword
        ));
    }
    for (property, css) in [
        ("list-style-type", r#""Marker name""#),
        ("text-overflow", "clip ellipsis"),
    ] {
        let parsed = parse(property, css).unwrap_or_else(|| panic!("valid {property}: {css}"));
        assert!(parsed.values.is_none(), "{property}: {css}");
    }
    let pair = parse("paint-order", "fill stroke").unwrap();
    assert!(pair.values.is_none());
    assert_eq!(pair.css_text, "fill");
    let block = crate::parse_declaration_block("paint-order: fill stroke");
    block.with_declarations(|declarations| {
        use style::properties::{LonghandId, PropertyDeclaration, PropertyDeclarationId};
        let (PropertyDeclaration::PaintOrder(value), _) = declarations
            .get(PropertyDeclarationId::Longhand(LonghandId::PaintOrder))
            .unwrap()
        else {
            panic!("paint-order declaration");
        };
        assert_eq!(value.specified_components_to_css_string(), "fill stroke");
    });
}
