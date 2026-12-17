use super::*;

#[test]
fn image_rendering_keywords_survive_typed_om_and_inheritance() {
    let mut vm = new_parsed_test_vm(
        "https://image-rendering.test/",
        "<!doctype html><div><img></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const property = 'image-rendering';
                const parent = document.querySelector('div');
                const image = document.querySelector('img');
                const declared = parent.attributeStyleMap;
                const inherited = image.computedStyleMap();
                for (const keyword of ['smooth', 'high-quality']) {
                    if (!CSS.supports(property, keyword)) return 'unsupported ' + keyword;
                    declared.set(property, new CSSKeywordValue(keyword));
                    for (const value of [CSSStyleValue.parse(property, keyword),
                                         declared.get(property), inherited.get(property)]) {
                        if (!(value instanceof CSSKeywordValue) || value.value !== keyword)
                            return 'keyword ' + keyword;
                    }
                    parent.style.imageRendering = keyword + ' crisp-edges';
                    if (parent.style.imageRendering !== keyword ||
                        getComputedStyle(image).imageRendering !== keyword)
                        return 'serialization ' + keyword;
                }
                return 'ok';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn scroll_snap_type_style_maps_retain_explicit_strictness() {
    let mut vm = new_parsed_test_vm(
        "https://scroll-snap-type.test/",
        "<!doctype html><style>div { scroll-snap-type: inline proximity }</style><div></div><div></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const property = 'scroll-snap-type';
                const [first, second] = document.querySelectorAll('div');
                const rule = document.styleSheets[0].cssRules[0];
                const map = first.attributeStyleMap;
                const computed = first.computedStyleMap();
                const keyword = (value, text) => value instanceof CSSKeywordValue && value.value === text;
                const opaque = (value, text) => value.constructor === CSSStyleValue && String(value) === text;
                const pair = rule.styleMap.get(property);
                if (!opaque(pair, 'inline') || !opaque(computed.get(property), 'inline'))
                    return 'rule';
                for (const axis of ['none', 'x', 'y', 'block', 'inline', 'both']) {
                    map.set(property, new CSSKeywordValue(axis));
                    if (!keyword(map.get(property), axis) || !keyword(computed.get(property), axis))
                        return axis;
                }
                map.set(property, pair);
                if (!opaque(map.getAll(property)[0], 'inline') || !opaque(computed.get(property), 'inline'))
                    return 'copy from rule';
                second.attributeStyleMap.set(property, map.get(property));
                if (!opaque(second.attributeStyleMap.get(property), 'inline') ||
                    second.style.scrollSnapType !== 'inline' || getComputedStyle(first).scrollSnapType !== 'inline')
                    return 'copy from element';
                first.style.scrollSnapType = 'inline';
                if (!keyword(map.get(property), 'inline') || !keyword(computed.get(property), 'inline'))
                    return 'implicit strictness';
                map.set(property, CSSStyleValue.parse(property, 'x mandatory'));
                if (!opaque(map.get(property), 'x mandatory')) return 'mandatory';
                try {
                    map.set(property, new CSSKeywordValue('inline proximity'));
                    return 'accepted two keywords';
                } catch (error) {
                    if (!(error instanceof TypeError)) throw error;
                }
                return first.style.scrollSnapType;
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "x mandatory");
}

#[test]
fn paint_order_style_maps_retain_explicit_components() {
    let mut vm = new_parsed_test_vm(
        "https://css-paint-order.test/",
        "<!doctype html><style>div { paint-order: fill stroke }</style><div></div><div></div>",
    );
    let result = vm
        .eval(
            r#"
            JSON.stringify((() => {
                const property = 'paint-order';
                const [first, second] = document.querySelectorAll('div');
                const rule = document.styleSheets[0].cssRules[0];
                const opaque = value => value.constructor === CSSStyleValue && String(value) === 'fill';
                const keyword = value => value instanceof CSSKeywordValue && value.value === 'fill';
                const ruleValue = rule.styleMap.get(property);
                const fromRule = opaque(ruleValue) && opaque(first.computedStyleMap().get(property));

                first.attributeStyleMap.set(property, new CSSKeywordValue('fill'));
                const scalar = keyword(first.attributeStyleMap.get(property)) &&
                    keyword(first.computedStyleMap().get(property));
                first.attributeStyleMap.set(property, ruleValue);
                const list = first.attributeStyleMap.get(property);
                const compound = opaque(list) && opaque(first.computedStyleMap().get(property));

                second.attributeStyleMap.set(property, list);
                const copied = opaque(second.attributeStyleMap.get(property));
                const serialized = rule.style.getPropertyValue(property) === 'fill' &&
                    first.style.getPropertyValue(property) === 'fill' &&
                    getComputedStyle(first).getPropertyValue(property) === 'fill';
                first.style.setProperty(property, 'fill');
                const restored = keyword(first.attributeStyleMap.get(property)) &&
                    keyword(first.computedStyleMap().get(property));
                return {fromRule, scalar, compound, copied, serialized, restored};
            })());
            "#,
        )
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "fromRule": true, "scalar": true, "compound": true,
            "copied": true, "serialized": true, "restored": true,
        })
    );
}

#[test]
fn font_variant_caps_round_trips_through_typed_and_computed_styles() {
    let mut vm = new_parsed_test_vm(
        "https://font-variant-caps.test/",
        "<!doctype html><div><span></span></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const element = document.querySelector('div');
                const property = 'font-variant-caps';
                for (const value of ['normal', 'small-caps', 'all-small-caps', 'petite-caps',
                                     'all-petite-caps', 'unicase', 'titling-caps']) {
                    element.attributeStyleMap.set(property, new CSSKeywordValue(value));
                    for (const map of [element.attributeStyleMap, element.computedStyleMap()]) {
                        const keyword = map.get(property);
                        if (!(keyword instanceof CSSKeywordValue) || keyword.value !== value)
                            return 'typed value: ' + value;
                    }
                    if (getComputedStyle(element.firstElementChild).fontVariantCaps !== value)
                        return 'inherited value: ' + value;
                    element.style.cssText = '';
                    element.style.fontVariant = value;
                    if (element.style.fontVariantCaps !== value) return 'font-variant: ' + value;
                    const validInFont = value === 'normal' || value === 'small-caps';
                    if (CSS.supports('font', value + ' 16px serif') !== validInFont)
                        return 'font: ' + value;
                }
                element.style.fontVariantCaps = 'normal unicase';
                return element.style.fontVariantCaps;
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "titling-caps");
}

#[test]
fn text_indent_preserves_keywords_when_copying_typed_values() {
    let mut vm = new_parsed_test_vm(
        "https://text-indent.test/",
        "<!doctype html><div></div><div style='font-size: 20px'></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const [source, target] = document.querySelectorAll('div');
                const prop = 'text-indent';
                for (const [input, specified, computed] of [
                    ['each-line 2em', '2em each-line', '40px each-line'],
                    ['hanging -15%', '-15% hanging', '-15% hanging'],
                    ['each-line 1em HANGING', '1em hanging each-line', '20px hanging each-line'],
                ]) {
                    source.style.textIndent = input;
                    const value = source.attributeStyleMap.get(prop);
                    if (value?.constructor !== CSSStyleValue || String(value) !== specified)
                        return input + ' read as ' + value;
                    target.attributeStyleMap.set(prop, value);
                    if (target.style.textIndent !== specified)
                        return input + ' copied as ' + target.style.textIndent;
                    const resolved = getComputedStyle(target).textIndent;
                    if (resolved !== computed) return input + ' computed as ' + resolved;
                }
                for (const invalid of ['hanging', 'each-line 1px each-line', '1px hanging 2px']) {
                    if (CSS.supports(prop, invalid)) return 'accepted ' + invalid;
                }
                target.attributeStyleMap.set(prop, CSS.px(3));
                const simple = target.attributeStyleMap.get(prop);
                return simple instanceof CSSUnitValue && simple.value === 3 && simple.unit === 'px'
                    ? 'ok' : 'lost simple length';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn break_keywords_round_trip_without_extending_page_break_shorthands() {
    let mut vm = new_parsed_test_vm("https://break.test/", "<!doctype html><div></div>");
    let result = vm.eval(r#"
            (() => {
                const target = document.querySelector('div');
                const avoids = ['avoid-page', 'avoid-column', 'avoid-region'];
                const breaks = ['column', 'recto', 'verso', 'region'];
                for (const suffix of ['before', 'after', 'inside']) {
                    const prop = 'break-' + suffix;
                    const legacy = 'page-' + prop;
                    const inside = suffix === 'inside';
                    for (const value of [...avoids, ...breaks]) {
                        if (inside && breaks.includes(value)) {
                            if (CSS.supports(prop, value)) return prop + ' accepted ' + value;
                            continue;
                        }
                        const parsed = CSSStyleValue.parse(prop, value.toUpperCase());
                        if (!(parsed instanceof CSSKeywordValue) || parsed.value !== value)
                            return prop + ' parsed ' + parsed;
                        target.attributeStyleMap.set(prop, new CSSKeywordValue(value));
                        for (const map of [target.attributeStyleMap, target.computedStyleMap()]) {
                            const keyword = map.get(prop);
                            if (!(keyword instanceof CSSKeywordValue) || keyword.value !== value)
                                return prop + ' read ' + keyword + ' for ' + value;
                        }
                        if (CSS.supports(legacy, value) || target.style.getPropertyValue(legacy) !== '')
                            return legacy + ' exposed ' + value;
                        target.style.setProperty(legacy, value);
                        if (target.style.getPropertyValue(prop) !== value)
                            return legacy + ' overwrote ' + value;
                    }
                    target.style.setProperty(legacy, 'always');
                    if (inside) {
                        if (CSS.supports(legacy, 'always')) return legacy + ' accepted always';
                    } else if (target.style.getPropertyValue(prop) !== 'page' ||
                               target.style.getPropertyValue(legacy) !== 'always') {
                        return legacy + ' lost always';
                    }
                }
                return 'ok';
            })()
            "#).expect("evaluate CSS break values");
    assert_eq!(result, "ok");
}

#[test]
fn computed_vertical_align_preserves_zero_and_compound_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-vertical-align.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_vertical_align.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn native_text_size_adjust_reifies_specified_and_computed_percentages() {
    use moli_css_parse::parse_typed_style_value;
    use style::moli_declaration_block::parse_declaration_block;
    use style::properties::{LonghandId, PropertyDeclaration, PropertyDeclarationId};
    use style::servo_arc::Arc;
    use style::typed_om::{NumericValue, ToTyped, TypedValue, TypedValueList};
    use style::values::specified::text::TextSizeAdjust;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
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
        percent(value.to_computed_typed_value_list().unwrap(), expected);
        percent(
            ToTyped::to_computed_typed_value_list(&value).unwrap(),
            expected,
        );
        percent(
            Box::new(value.clone())
                .to_computed_typed_value_list()
                .unwrap(),
            expected,
        );
        percent(
            Arc::new(value.clone())
                .to_computed_typed_value_list()
                .unwrap(),
            expected,
        );
        assert_eq!(
            style::moli_declaration_block::CssDeclarationBlock::new(block).css_text(),
            css_text
        );
    }
    for (source, expected) in [("AUTO", "auto"), ("n\\6fne", "none")] {
        let parsed = parse_typed_style_value("text-size-adjust", source, None).unwrap();
        assert!(
            matches!(parsed.values.unwrap().native().unwrap().values.as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected)
        );
    }
    for source in ["-3.14%", "10px", "10", "none auto", "10%, 20%"] {
        assert!(parse_typed_style_value("text-size-adjust", source, None).is_none());
    }
    for source in ["calc(10% * sibling-index())", "calc(10% * sibling-count())"] {
        let parsed = parse_typed_style_value("text-size-adjust", source, None).unwrap();
        assert!(parsed.values.is_none(), "{source}");
        let value = TextSizeAdjust::Dynamic(source.to_owned().into());
        assert!(value.to_typed_value_list().is_none());
        assert!(value.to_computed_typed_value_list().is_none());
    }
    for (value, expected) in [
        (TextSizeAdjust::Auto, "auto"),
        (TextSizeAdjust::None, "none"),
    ] {
        assert!(
            matches!(value.to_computed_typed_value_list().unwrap().values.as_slice(),
            [TypedValue::Keyword(value)] if value.0 == expected)
        );
    }
    assert!(
        matches!(1.0f32.to_computed_typed_value_list().unwrap().values.as_slice(),
        [TypedValue::Numeric(NumericValue::Unit(value))]
            if value.unit_str() == "number" && value.value == 1.0)
    );
}

#[test]
fn css_style_property_maps_reify_text_size_adjust_percentages() {
    let mut vm = new_parsed_test_vm(
        "https://css-text-size-adjust.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_text_size_adjust.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(325));
}

#[test]
fn native_column_count_numbers_reify_without_changing_range_validation() {
    use moli_css_parse::parse_typed_style_value;
    use style::typed_om::{NumericValue, TypedValue};

    crate::style_engine::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [("1", 1.0), ("2", 2.0), ("12", 12.0)] {
        let parsed = parse_typed_style_value("column-count", source, None).unwrap();
        assert!(matches!(
            parsed.values.unwrap().native().unwrap().values.as_slice(),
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
        let parsed = parse_typed_style_value("column-count", source, None).unwrap();
        assert!(matches!(
            parsed.values.unwrap().native().unwrap().values.as_slice(),
            [TypedValue::Numeric(_)]
        ));
    }
    for source in ["auto", "AUTO", "\\61 uto"] {
        let parsed = parse_typed_style_value("column-count", source, None).unwrap();
        assert!(matches!(
            parsed.values.unwrap().native().unwrap().values.as_slice(),
            [TypedValue::Keyword(value)] if value.0 == "auto"
        ));
    }
    for source in ["0", "-1", "1.5", "none", "2px", "50%", "1 2"] {
        assert!(parse_typed_style_value("column-count", source, None).is_none());
    }
}

#[test]
fn css_style_property_maps_reify_numeric_column_count_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-column-count.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_column_count.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(325));
}

#[test]
fn native_font_palette_builtin_keywords_leave_named_palettes_opaque() {
    use moli_css_parse::parse_typed_style_value;
    use style::typed_om::TypedValue;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [
        ("normal", "normal"),
        ("NORMAL", "normal"),
        ("light", "light"),
        ("LIGHT", "light"),
        ("dark", "dark"),
        ("d\\61rk", "dark"),
    ] {
        let parsed = parse_typed_style_value("font-palette", source, None).unwrap();
        assert_eq!(parsed.css_text, expected);
        assert!(matches!(
            parsed.values.unwrap().native().unwrap().values.as_slice(),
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
        let parsed = parse_typed_style_value("font-palette", source, None).unwrap();
        assert!(parsed.values.is_none(), "{source}");
    }
    assert!(parse_typed_style_value("font-palette", "Augusta", None).is_none());
}

#[test]
fn css_style_property_maps_reify_builtin_font_palettes() {
    let mut vm = new_parsed_test_vm(
        "https://css-font-palette.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_font_palette.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(225));
}

#[test]
fn native_font_style_keywords_preserve_angular_and_calculated_values() {
    use moli_css_parse::parse_typed_style_value;
    use style::typed_om::{ToTyped, TypedValue};
    use style::values::computed::font::FontStyle as ComputedFontStyle;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [
        ("normal", "normal"),
        ("ITALIC", "italic"),
        ("oblique", "oblique"),
        ("o\\62lique", "oblique"),
        ("oblique 0deg", "normal"),
        ("oblique 14deg", "oblique"),
    ] {
        let parsed = parse_typed_style_value("font-style", source, None).unwrap();
        assert_eq!(parsed.css_text, expected);
        assert!(matches!(
            parsed.values.unwrap().native().unwrap().values.as_slice(),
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
        let parsed = parse_typed_style_value("font-style", source, None).unwrap();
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
fn css_style_property_maps_reify_font_style_keywords_without_losing_angles() {
    let mut vm = new_parsed_test_vm(
        "https://css-font-style.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_font_style.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(275));
}

#[test]
fn native_scoped_names_preserve_decoded_identifiers_and_opaque_lists() {
    use moli_css_parse::parse_typed_style_value;
    use style::typed_om::TypedValue;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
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
            let parsed = parse_typed_style_value(property, source, None).unwrap();
            assert!(matches!(
                parsed.values.unwrap().native().unwrap().values.as_slice(),
                [TypedValue::Keyword(value)] if value.0 == expected
            ));
        }
        for source in ["--a, --b", "--a, --a", "--A, --a", "--foo\\2e bar, --é"] {
            let parsed = parse_typed_style_value(property, source, None).unwrap();
            assert!(parsed.values.is_none(), "{property}: {source}");
        }
    }
}

#[test]
fn css_style_property_maps_reify_scoped_names_without_splitting_lists() {
    let mut vm = new_parsed_test_vm(
        "https://css-scoped-names.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_scoped_names.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(600));
}

#[test]
fn native_font_alternates_reify_keywords_without_exposing_function_arguments() {
    use moli_css_parse::parse_typed_style_value;
    use style::typed_om::TypedValue;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
    for (source, expected) in [
        ("normal", "normal"),
        ("historical-forms", "historical-forms"),
        ("HISTORICAL-FORMS", "historical-forms"),
        ("h\\69storical-forms", "historical-forms"),
    ] {
        let parsed = parse_typed_style_value("font-variant-alternates", source, None).unwrap();
        assert_eq!(parsed.css_text, expected);
        assert!(matches!(
            parsed.values.unwrap().native().unwrap().values.as_slice(),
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
        let parsed = parse_typed_style_value("font-variant-alternates", source, None).unwrap();
        assert!(parsed.values.is_none(), "{source}");
    }
}

#[test]
fn css_style_property_maps_reify_font_alternates_and_preserve_functional_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-font-alternates.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_font_alternates.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(150));
}

#[test]
fn native_default_keywords_reify_while_compound_values_remain_opaque() {
    use moli_css_parse::parse_typed_style_value;
    use style::typed_om::TypedValue;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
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
            let parsed = parse_typed_style_value(property, &source, None)
                .unwrap_or_else(|| panic!("valid {property}: {source}"));
            assert_eq!(parsed.css_text, keyword);
            let values = parsed.values.unwrap();
            assert!(
                matches!(values.native().unwrap().values.as_slice(),
                [TypedValue::Keyword(value)] if value.0 == keyword),
                "{property}: {source}"
            );
        }
        let parsed = parse_typed_style_value(property, compound, None)
            .unwrap_or_else(|| panic!("valid {property}: {compound}"));
        assert!(parsed.values.is_none(), "{property}: {compound}");
    }
}

#[test]
fn css_style_property_maps_reify_native_default_keywords_and_preserve_opaque_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-default-keywords.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_default_keywords.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]));
    assert_eq!(result["checks"], 4206);
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(750));
}

#[test]
fn css_style_property_maps_preserve_step_keywords_and_opaque_easing_lists() {
    let mut vm = new_parsed_test_vm(
        "https://css-typed-easings.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_easings.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert!(result["checks"].as_u64().unwrap() >= 1000, "{result}");
}

#[test]
fn css_style_property_maps_reject_numeric_shorthand_writes_atomically() {
    let mut vm = new_parsed_test_vm(
        "https://css-typed-shorthands.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(include_str!("css_typed_shorthand_writes.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 725, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn css_style_property_maps_round_trip_grid_auto_flow_with_repeated_tracks() {
    let mut vm = new_parsed_test_vm(
        "https://typed-grid-shorthand.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.createElement("div");
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(".grid {}");
  const rule = sheet.cssRules[0];
  for (const [css, track, value] of [
    ["repeat(3, 80px) / auto-flow", "grid-template-rows", "repeat(3, 80px)"],
    ["auto-flow dense 10px / repeat(auto-fill, 2em)", "grid-template-columns", "repeat(auto-fill, 2em)"]
  ]) {
    element.style.grid = css;
    const parsed = CSSStyleValue.parse("grid", css);
    const entries = element.attributeStyleMap.getAll("grid");
    if (parsed.constructor !== CSSStyleValue || String(parsed) !== css ||
        entries.length !== 1 || entries[0].constructor !== CSSStyleValue || String(entries[0]) !== css)
      return "read " + css;
    rule.styleMap.set("grid", entries[0]);
    if (rule.style.grid !== css || rule.style.getPropertyValue(track) !== value ||
        String(rule.styleMap.get("grid")) !== css)
      return "copy " + css;
  }
  return "ok";
})()
"#,
        )
        .expect("grid should keep repeated tracks across inline and rule style maps");
    assert_eq!(result, "ok");
}

#[test]
fn css_style_property_maps_reify_single_grid_line_identifiers() {
    let mut vm = new_parsed_test_vm("https://typed-grid-lines.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const keyword = (value, name) => value instanceof CSSKeywordValue && value.value === name;
  const el = document.createElement("div");
  document.body.append(el);
  const inline = el.attributeStyleMap;
  const computed = el.computedStyleMap();
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(".test {}");
  const rule = sheet.cssRules[0].styleMap;
  for (const property of ["grid-row-start", "grid-row-end", "grid-column-start", "grid-column-end"]) {
    if (!keyword(computed.get(property), "auto")) return property + " initial";
    for (const [source, name] of [["AUTO", "auto"], ["a\\75 to", "auto"],
                                   ["TrackName", "TrackName"], ["My\\ line", "My line"]]) {
      const parsed = CSSStyleValue.parseAll(property, source);
      if (parsed.length !== 1 || !keyword(parsed[0], name))
        return property + " parse " + source;
      rule.set(property, new CSSKeywordValue(name));
      if (!keyword(rule.get(property), name)) return property + " rule " + source;
      inline.set(property, rule.get(property));
      if (!keyword(inline.get(property), name) || !keyword(computed.get(property), name))
        return property + " read " + source;
    }
    for (const css of ["2", "span 2", "3 TrackName", "span TrackName"]) {
      const value = CSSStyleValue.parse(property, css);
      inline.set(property, value);
      if (value.constructor !== CSSStyleValue || inline.get(property).constructor !== CSSStyleValue ||
          computed.get(property).constructor !== CSSStyleValue)
        return property + " compound " + css;
    }
    const before = el.style.cssText;
    let error;
    try { inline.set(property, new CSSKeywordValue("span")); } catch (e) { error = e; }
    if (!(error instanceof TypeError) || el.style.cssText !== before) return property + " invalid";
    inline.set(property, "var(--line, auto)");
    if (!(inline.get(property) instanceof CSSUnparsedValue) ||
        !keyword(computed.get(property), "auto"))
      return property + " var";
  }
  return "ok";
})()
"#,
        )
        .expect("grid lines should expose auto and standalone names as identifiers");
    assert_eq!(result, "ok");
}

#[test]
fn css_style_property_maps_reject_math_for_opaque_values() {
    let mut vm = new_parsed_test_vm("https://typed-math-writes.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.createElement("div");
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(".test {}");
  const rule = sheet.cssRules[0];
  const number = new CSSMathSum(2, 3);
  const length = new CSSMathSum(CSS.px(2), CSS.em(1));
  for (const [map, style] of [[el.attributeStyleMap, el.style], [rule.styleMap, rule.style]]) {
    style.cssText = "color: red";
    for (const [property, input] of [
      ["grid-row-start", number], ["grid-row-end", number],
      ["grid-column-start", number], ["grid-column-end", number],
      ["aspect-ratio", number], ["object-position", length],
    ]) {
      map.set(property, String(input));
      const opaque = map.get(property);
      if (opaque.constructor !== CSSStyleValue)
        return "expected opaque " + property;
      map.set(property, opaque);
      style.setProperty(property, "inherit", "important");
      const before = style.cssText;
      let error;
      try { map.set(property, input); } catch (e) { error = e; }
      if (!(error instanceof TypeError) || style.cssText !== before)
        return JSON.stringify([property, "invalid write", before, style.cssText]);
    }
    map.set("width", length);
    map.set("column-count", number);
    if (!map.get("width").equals(length) || !map.get("column-count").equals(number))
      return "numeric expression changed";
  }
  return "ok";
})()
"#,
        )
        .expect("typed writes should require a numeric value for the whole property");
    assert_eq!(result, "ok");
}

#[test]
fn css_style_declarations_commit_before_custom_element_reactions() {
    let mut vm = new_parsed_test_vm("https://css-style-reactions.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_style_reactions.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_retain_declared_units_until_the_declaration_changes() {
    let mut vm = new_parsed_test_vm(
        "https://css-declared-units.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_declared_units.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_accept_percentage_units_without_weakening_type_checks() {
    let mut vm = new_parsed_test_vm(
        "https://css-percentages.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_percentage_writes.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_defer_percentage_ranges_until_computed_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-percentage-ranges.test/",
        "<!doctype html><body><div id=target></div>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
                const element = document.getElementById('target');
                for (const property of ['width', 'height', 'padding-left']) {
                    const input = CSS.percent(-12.5);
                    element.attributeStyleMap.set(property, input);
                    if (element.style.getPropertyValue(property) !== 'calc(-12.5%)')
                        throw new Error(property + ': range must be deferred in the declaration');
                    if (input.value !== -12.5) throw new Error('input was mutated');
                    const computed = element.computedStyleMap().get(property);
                    if (!(computed instanceof CSSUnitValue) || computed.unit !== 'percent' || computed.value !== 0)
                        throw new Error(property + ': computed percentage was not clamped: ' + computed);
                }
                return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_share_declarations_and_validate_native_types() {
    let mut vm = new_parsed_test_vm(
        "https://css-style-map.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_style_property_map.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_reject_unsupported_unparsed_storage_atomically() {
    let mut vm = new_storage_test_vm("https://css-style-map-unparsed.test/");
    assert_eq!(vm.eval(r#"(() => {
        const sheet = new CSSStyleSheet(); sheet.replaceSync('div { width: 2px; --x: old; }');
        const el = document.createElement('div'); el.style.cssText = 'width: 2px; --x: old;';
        for (const [style, map] of [[el.style, el.attributeStyleMap], [sheet.cssRules[0].style, sheet.cssRules[0].styleMap]]) {
            for (const [property, parts] of [['width', ['red']], ['width', ['10px']], ['width', []], ['--x', []]]) {
                const before = style.cssText;
                try { map.set(property, new CSSUnparsedValue(parts)); return false; }
                catch (e) { if (e.name !== 'NotSupportedError') throw e; }
                if (style.cssText !== before) return false;
            }
        }
        return true;
    })()"#).unwrap(), "true");
}
