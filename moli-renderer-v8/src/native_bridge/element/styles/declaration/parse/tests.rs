use crate::css_style::CssStyleEntry as StyleEntry;
use crate::native_bridge::element::styles::declaration::properties::known_style_property;

use super::cssom_mutation::parse_style_property_entries_for_cssom_write;
use super::declaration_parser::parse_style_property_entries_with_base;
use super::pdb_compat::{
    cssom_style_property_write_uses_pdb, parse_style_property_entries_with_pdb,
    style_entry_is_pdb_safe, style_entry_is_pdb_supplemental_side_entry,
    style_property_affected_names_with_pdb, stylo_pdb_entries_for_property,
};
use super::property_access::{
    pdb_property_priority_for_cssom_query_with_side_entries,
    pdb_property_value_for_cssom_query_with_side_entries,
};
use super::{
    animation_shorthand_longhands, font_shorthand_longhands, font_variant_longhands,
    transition_shorthand_longhands,
};

#[test]
fn preparsed_pdb_property_preserves_replacement_order_priority_and_shorthand_resets() {
    use super::pdb_compat::parse_pdb_style_property;

    crate::style_engine::ensure_stylo_browser_compat_prefs();
    for seed in [
        "",
        "color: blue; margin-left: 9px !important; margin-right: 8px; width: 7px !important; --token: old !important; padding: 1px;",
        "all: initial; border: 1px solid red; font: 16px serif; background: blue;",
    ] {
        for (name, value) in [
            ("left", "3px"),
            ("width", "calc(2px + 3px)"),
            ("font-size", "72px"),
            ("font-weight", "700"),
            ("color", "rgb(1, 2, 3)"),
            ("margin", "1px 2px"),
            ("padding", "3px 4px"),
            ("border-color", "green"),
            ("border", "1px solid green"),
            ("font", "italic 14px serif"),
            ("background", "red"),
            ("transform", "translateX(3px)"),
            ("--token", "new"),
        ] {
            for priority in [false, true] {
                let (_, native) = parse_pdb_style_property(name, value, priority)
                    .expect("ordinary property should parse");
                let native = native.expect("ordinary property should retain typed declarations");
                let mut expected = moli_css_parse::parse_declaration_block(seed);
                assert_ne!(
                    expected
                        .set_property_with_projection(name, value, priority)
                        .set_result,
                    moli_css_parse::CssSetResult::ParseError
                );
                let mut actual = moli_css_parse::parse_declaration_block(seed);
                actual.apply_parsed_property(native, false);
                assert_eq!(
                    actual.css_text(),
                    expected.css_text(),
                    "{seed}; {name}: {value}, important={priority}"
                );
                assert_eq!(
                    actual.property_priority(name),
                    expected.property_priority(name)
                );
            }
        }
    }
}

#[test]
fn preparsed_pdb_property_keeps_unresolved_and_compatibility_adapters() {
    use super::pdb_compat::parse_pdb_style_property;

    for (name, value) in [
        ("all", "initial"),
        ("margin", "var(--gap)"),
        ("width", "env(safe-area-inset-left)"),
        ("--token", "var(--other)"),
        ("overflow", "overlay"),
    ] {
        let (_, native) = parse_pdb_style_property(name, value, false)
            .expect("adapter value should remain accepted");
        assert!(
            native.is_none(),
            "{name}: {value} needs the adapter write path"
        );
    }
}

#[test]
fn css_math_properties_reject_invalid_values_with_stylo_parser() {
    for (property, value) in [
        ("transform", "rotate(calc((0.25turn error)))"),
        ("width", "calc(7px * up)"),
        ("width", "calc(5px / 1px)"),
        ("width", "calc(5px * 1px)"),
        ("width", "round(nearest, 1px, 1px, 1px)"),
        ("width", "round(nearest, 1px)"),
        ("width", "calc([])"),
        ("width", "calc( [])"),
    ] {
        assert!(
            parse_style_property_entries_with_base(property, value, false, None).is_none(),
            "{property}: {value} should be rejected"
        );
    }
}

#[test]
fn cssom_write_rejects_mixed_css_wide_keywords() {
    for (property, value) in [
        ("border-spacing", "5px inherit"),
        ("margin", "inherit 5px"),
        ("border-radius", "1px 0 3px inherit"),
        ("overflow", "inherit scroll"),
    ] {
        assert!(
            parse_style_property_entries_for_cssom_write(property, value, false, None).is_none(),
            "{property}: {value} should reject CSS-wide keyword mixed with ordinary values"
        );
    }

    assert!(
        parse_style_property_entries_for_cssom_write("border-spacing", "inherit", false, None)
            .is_some()
    );
}

#[test]
fn css_math_properties_serialize_through_stylo_parser() {
    let cssom_width = parse_style_property_entries_for_cssom_write(
        "width",
        "calc(10px + 1vmin + 10%)",
        false,
        None,
    )
    .expect("CSSOM width should parse through the PDB value-fragment path");
    assert!(
        cssom_style_property_write_uses_pdb("width", "calc(10px + 1vmin + 10%)"),
        "numeric longhand CSSOM writes should no longer fall back to the renderer base parser"
    );
    assert_eq!(cssom_width.entries.len(), 1);
    assert_eq!(cssom_width.entries[0].name, "width");
    assert_eq!(cssom_width.entries[0].value, "calc(10% + 10px + 1vmin)");
    assert!(style_entry_is_pdb_safe(&cssom_width.entries[0]));

    let cssom_height =
        parse_style_property_entries_for_cssom_write("height", "clamp(1px,2px,3px)", false, None)
            .expect("CSSOM height should parse through the PDB value-fragment path");
    assert!(cssom_style_property_write_uses_pdb(
        "height",
        "clamp(1px,2px,3px)"
    ));
    assert_eq!(cssom_height.entries.len(), 1);
    assert_eq!(cssom_height.entries[0].name, "height");
    assert_eq!(cssom_height.entries[0].value, "calc(2px)");
    assert!(style_entry_is_pdb_safe(&cssom_height.entries[0]));

    let cssom_margin =
        parse_style_property_entries_for_cssom_write("margin", "1px 2px", false, None)
            .expect("CSSOM margin shorthand should parse through the PDB value-fragment path");
    assert!(
        cssom_style_property_write_uses_pdb("margin", "1px 2px"),
        "physical box shorthand CSSOM writes should no longer fall back to the entries adapter"
    );
    assert_eq!(
        cssom_margin
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.value.as_str()))
            .collect::<Vec<_>>(),
        [
            ("margin-top", "1px"),
            ("margin-right", "2px"),
            ("margin-bottom", "1px"),
            ("margin-left", "2px")
        ]
    );
    assert!(cssom_margin.entries.iter().all(style_entry_is_pdb_safe));

    let cssom_padding = parse_style_property_entries_for_cssom_write(
        "padding",
        "calc(calc(12px)) 2px",
        false,
        None,
    )
    .expect("CSSOM padding shorthand should parse through the PDB value-fragment path");
    assert!(
        cssom_style_property_write_uses_pdb("padding", "calc(calc(12px)) 2px"),
        "physical padding shorthand CSSOM writes should no longer fall back to the entries adapter"
    );
    assert_eq!(
        cssom_padding
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.value.as_str()))
            .collect::<Vec<_>>(),
        [
            ("padding-top", "calc(12px)"),
            ("padding-right", "2px"),
            ("padding-bottom", "calc(12px)"),
            ("padding-left", "2px")
        ]
    );
    assert!(cssom_padding.entries.iter().all(style_entry_is_pdb_safe));

    let cssom_margin_top = parse_style_property_entries_for_cssom_write(
        "margin-top",
        "clamp(1px,2px,3px)",
        false,
        None,
    )
    .expect("CSSOM margin-top should parse through the PDB value-fragment path");
    assert!(
        cssom_style_property_write_uses_pdb("margin-top", "clamp(1px,2px,3px)"),
        "physical box longhand CSSOM writes should no longer fall back to the entries adapter"
    );
    assert_eq!(cssom_margin_top.entries.len(), 1);
    assert_eq!(cssom_margin_top.entries[0].name, "margin-top");
    assert_eq!(cssom_margin_top.entries[0].value, "calc(2px)");
    assert!(style_entry_is_pdb_safe(&cssom_margin_top.entries[0]));

    let cssom_margin_block =
        parse_style_property_entries_for_cssom_write("margin-block", "1px 2px", false, None)
            .expect("CSSOM margin-block should parse through the PDB value-fragment path");
    assert!(
        cssom_style_property_write_uses_pdb("margin-block", "1px 2px"),
        "logical box shorthand CSSOM writes should no longer fall back to the entries adapter"
    );
    assert_eq!(
        cssom_margin_block
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.value.as_str()))
            .collect::<Vec<_>>(),
        [("margin-block-start", "1px"), ("margin-block-end", "2px")]
    );
    assert!(
        cssom_margin_block
            .entries
            .iter()
            .all(style_entry_is_pdb_safe)
    );

    let cssom_margin_inline_start = parse_style_property_entries_for_cssom_write(
        "margin-inline-start",
        "clamp(1px,2px,3px)",
        false,
        None,
    )
    .expect("CSSOM margin-inline-start should parse through the PDB value-fragment path");
    assert!(cssom_style_property_write_uses_pdb(
        "margin-inline-start",
        "clamp(1px,2px,3px)"
    ));
    assert_eq!(cssom_margin_inline_start.entries.len(), 1);
    assert_eq!(
        cssom_margin_inline_start.entries[0].name,
        "margin-inline-start"
    );
    assert_eq!(cssom_margin_inline_start.entries[0].value, "calc(2px)");
    assert!(style_entry_is_pdb_safe(
        &cssom_margin_inline_start.entries[0]
    ));

    let cssom_padding_left = parse_style_property_entries_for_cssom_write(
        "padding-left",
        "calc(calc(12px))",
        false,
        None,
    )
    .expect("CSSOM padding-left should parse through the PDB value-fragment path");
    assert!(
        cssom_style_property_write_uses_pdb("padding-left", "calc(calc(12px))"),
        "physical padding longhand CSSOM writes should no longer fall back to the entries adapter"
    );
    assert_eq!(cssom_padding_left.entries.len(), 1);
    assert_eq!(cssom_padding_left.entries[0].name, "padding-left");
    assert_eq!(cssom_padding_left.entries[0].value, "calc(12px)");
    assert!(style_entry_is_pdb_safe(&cssom_padding_left.entries[0]));

    let cssom_padding_inline_end = parse_style_property_entries_for_cssom_write(
        "padding-inline-end",
        "calc(calc(12px))",
        false,
        None,
    )
    .expect("CSSOM padding-inline-end should parse through the PDB value-fragment path");
    assert!(cssom_style_property_write_uses_pdb(
        "padding-inline-end",
        "calc(calc(12px))"
    ));
    assert_eq!(cssom_padding_inline_end.entries.len(), 1);
    assert_eq!(
        cssom_padding_inline_end.entries[0].name,
        "padding-inline-end"
    );
    assert_eq!(cssom_padding_inline_end.entries[0].value, "calc(12px)");
    assert!(style_entry_is_pdb_safe(
        &cssom_padding_inline_end.entries[0]
    ));

    for (property, value, expected_value) in [
        ("background-size", "10px 20px", "10px 20px"),
        ("block-size", "clamp(1px,2px,3px)", "calc(2px)"),
        ("letter-spacing", "clamp(1px,2px,3px)", "calc(2px)"),
        ("opacity", "0.5", "0.5"),
        ("opacity", "50%", "0.5"),
        ("opacity", "calc(-50% - 50%)", "calc(-100%)"),
        ("opacity", "clamp(50%,80%,70%)", "clamp(50%, 80%, 70%)"),
        ("opacity", "calc(-0.5 - 0.5)", "calc(-1)"),
        ("rotate", "45deg", "45deg"),
        ("scale", "2", "2"),
        ("tab-size", "4", "4"),
        ("text-indent", "calc(calc(12px))", "calc(12px)"),
        ("z-index", "3", "3"),
    ] {
        let parsed = parse_style_property_entries_for_cssom_write(property, value, false, None)
            .unwrap_or_else(|| {
                panic!("{property}: {value} should parse through the PDB value-fragment path")
            });
        assert!(
            cssom_style_property_write_uses_pdb(property, value),
            "{property}: {value} should no longer fall back to the renderer entries adapter"
        );
        assert_eq!(parsed.entries.len(), 1, "{property}: {value}");
        assert_eq!(parsed.entries[0].name, property, "{property}: {value}");
        assert_eq!(
            parsed.entries[0].value, expected_value,
            "{property}: {value}"
        );
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
        assert!(
            parse_style_property_entries_with_pdb(property, value, false).is_some(),
            "{property}: {value} should parse directly through PDB"
        );
    }

    for (property, value) in [
        ("background-size", "1px 2px 3px"),
        ("block-size", "banana"),
        ("letter-spacing", "1px 2px"),
        ("opacity", "banana"),
        ("rotate", "1px"),
        ("scale", "banana"),
        ("tab-size", "-1"),
        ("text-indent", "banana"),
        ("z-index", "1.5"),
    ] {
        assert!(
            parse_style_property_entries_for_cssom_write(property, value, false, None).is_none(),
            "{property}: {value} should be rejected by the PDB value-fragment path"
        );
        assert!(
            parse_style_property_entries_with_pdb(property, value, false).is_none(),
            "{property}: {value} should be rejected by direct PDB parsing"
        );
    }

    let width =
        parse_style_property_entries_with_base("width", "calc(10px + 1vmin + 10%)", false, None)
            .expect("valid calc width should parse");
    assert_eq!(width.entries.len(), 1);
    assert_eq!(width.entries[0].name, "width");
    assert_eq!(width.entries[0].value, "calc(10% + 10px + 1vmin)");

    let margin =
        parse_style_property_entries_with_base("margin-top", "clamp(1px,2px,3px)", false, None)
            .expect("valid clamp margin should parse");
    assert_eq!(margin.entries.len(), 1);
    assert_eq!(margin.entries[0].name, "margin-top");
    assert_eq!(margin.entries[0].value, "calc(2px)");

    let margin_shorthand = parse_style_property_entries_with_base("margin", "1px", false, None)
        .expect("valid margin shorthand should parse");
    assert_eq!(margin_shorthand.entries.len(), 4);
    assert_eq!(margin_shorthand.entries[0].name, "margin-top");
    assert_eq!(margin_shorthand.entries[0].value, "1px");
    assert_eq!(margin_shorthand.entries[1].name, "margin-right");
    assert_eq!(margin_shorthand.entries[1].value, "1px");
    assert_eq!(margin_shorthand.entries[2].name, "margin-bottom");
    assert_eq!(margin_shorthand.entries[2].value, "1px");
    assert_eq!(margin_shorthand.entries[3].name, "margin-left");
    assert_eq!(margin_shorthand.entries[3].value, "1px");

    let padding_shorthand =
        parse_style_property_entries_with_base("padding", "calc(calc(12px))", false, None)
            .expect("valid nested calc padding shorthand should parse");
    assert_eq!(padding_shorthand.entries.len(), 4);
    assert_eq!(padding_shorthand.entries[0].name, "padding-top");
    assert_eq!(padding_shorthand.entries[0].value, "calc(12px)");
    assert_eq!(padding_shorthand.entries[1].name, "padding-right");
    assert_eq!(padding_shorthand.entries[1].value, "calc(12px)");
    assert_eq!(padding_shorthand.entries[2].name, "padding-bottom");
    assert_eq!(padding_shorthand.entries[2].value, "calc(12px)");
    assert_eq!(padding_shorthand.entries[3].name, "padding-left");
    assert_eq!(padding_shorthand.entries[3].value, "calc(12px)");

    let border = parse_style_property_entries_with_base(
        "border",
        "calc(calc(10px)) solid pink",
        false,
        None,
    )
    .expect("valid nested calc border shorthand should parse through PDB");
    assert!(border.entries.iter().all(style_entry_is_pdb_safe));
    for (name, value) in [
        ("border-top-width", "calc(10px)"),
        ("border-right-width", "calc(10px)"),
        ("border-bottom-width", "calc(10px)"),
        ("border-left-width", "calc(10px)"),
        ("border-top-style", "solid"),
        ("border-right-style", "solid"),
        ("border-bottom-style", "solid"),
        ("border-left-style", "solid"),
    ] {
        assert!(
            border
                .entries
                .iter()
                .any(|entry| entry.name == name && entry.value == value),
            "border base fallback should materialize PDB entry {name}: {value}"
        );
    }

    let border_width =
        parse_style_property_entries_with_base("border-top-width", "calc(calc(10px))", false, None)
            .expect("valid nested calc border width longhand should parse through PDB");
    assert!(border_width.entries.iter().all(style_entry_is_pdb_safe));
    assert!(
        border_width
            .entries
            .iter()
            .any(|entry| { entry.name == "border-top-width" && entry.value == "calc(10px)" })
    );

    let border_width_shorthand =
        parse_style_property_entries_with_base("border-width", "calc(calc(12px))", false, None)
            .expect("valid nested calc border-width shorthand should parse through PDB");
    assert!(
        border_width_shorthand
            .entries
            .iter()
            .all(style_entry_is_pdb_safe)
    );
    for longhand in [
        "border-top-width",
        "border-right-width",
        "border-bottom-width",
        "border-left-width",
    ] {
        assert!(
            border_width_shorthand
                .entries
                .iter()
                .any(|entry| entry.name == longhand && entry.value == "calc(12px)"),
            "border-width base fallback should materialize PDB entry {longhand}"
        );
    }

    let border_top = parse_style_property_entries_with_base(
        "border-top",
        "calc(calc(11px)) solid pink",
        false,
        None,
    )
    .expect("valid nested calc border side shorthand should parse through PDB");
    assert!(border_top.entries.iter().all(style_entry_is_pdb_safe));
    for (name, value) in [
        ("border-top-width", "calc(11px)"),
        ("border-top-style", "solid"),
    ] {
        assert!(
            border_top
                .entries
                .iter()
                .any(|entry| entry.name == name && entry.value == value),
            "border-top base fallback should materialize PDB entry {name}: {value}"
        );
    }

    for (property, value) in [
        ("border", "banana"),
        ("border-width", "1px 2px 3px 4px 5px"),
        ("border-top-width", "1px 2px"),
        ("border-image-width", "banana"),
    ] {
        assert!(
            parse_style_property_entries_with_base(property, value, false, None).is_none(),
            "{property}: {value} should be rejected by the PDB-backed base fallback"
        );
    }
}

#[test]
fn content_visibility_cssom_writes_use_stylo_pdb() {
    for (value, expected) in [
        ("hidden", "hidden"),
        ("AUTO", "auto"),
        ("inherit", "inherit"),
    ] {
        assert!(cssom_style_property_write_uses_pdb(
            "content-visibility",
            value
        ));
        let parsed =
            parse_style_property_entries_for_cssom_write("content-visibility", value, true, None)
                .expect("content-visibility should parse through Stylo PDB");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].name, "content-visibility");
        assert_eq!(parsed.entries[0].value, expected);
        assert!(parsed.entries[0].priority);
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
    }

    assert!(
        parse_style_property_entries_for_cssom_write("content-visibility", "bogus", false, None,)
            .is_none()
    );
}

#[test]
fn content_alt_counters_validate_and_serialize_native_entries() {
    for (input, expected) in [
        ("\"\" / counter(cnt)", "\"\" / counter(cnt)"),
        (
            "\"regular text\" / \"alt text 1\" counter(cnt) \"alt text 2\"",
            "\"regular text\" / \"alt text 1\" counter(cnt) \"alt text 2\"",
        ),
        (
            "\"regular text\" / counter(cnt) \"alt text\"",
            "\"regular text\" / counter(cnt) \"alt text\"",
        ),
        (
            "\"regular text\" / counters(chapter, \".\", DECIMAL)",
            "\"regular text\" / counters(chapter, \".\")",
        ),
        (
            "\"main / label\" / /* alt */ counter(cnt)",
            "\"main / label\" / counter(cnt)",
        ),
    ] {
        let parsed = parse_style_property_entries_for_cssom_write("content", input, true, None)
            .unwrap_or_else(|| panic!("content: {input} should parse"));
        assert_eq!(parsed.entries.len(), 1, "content: {input}");
        assert_eq!(parsed.entries[0].name, "content", "content: {input}");
        assert_eq!(parsed.entries[0].value, expected, "content: {input}");
        assert!(parsed.entries[0].priority, "content: {input}");
        assert_eq!(parsed.affected_names, vec!["content".to_owned()]);
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
        assert!(
            !style_entry_is_pdb_supplemental_side_entry(&parsed.entries[0]),
            "content: {input} should use native parsing with the current Stylo backend"
        );
    }

    for invalid in [
        "none / counter(cnt)",
        "\"\" / counter()",
        "\"\" / url(alt.svg) counter(cnt)",
        "\"\" / open-quote counter(cnt)",
        "\"\" / counter(cnt) / \"extra\"",
        "\"\" / counter(cnt) }",
    ] {
        assert!(
            parse_style_property_entries_for_cssom_write("content", invalid, false, None).is_none(),
            "content: {invalid} should remain invalid"
        );
    }

    let ordinary = parse_style_property_entries_for_cssom_write(
        "content",
        "\"regular text\" / \"alt text\"",
        false,
        None,
    )
    .expect("ordinary string alt text should remain Stylo-backed");
    assert!(!style_entry_is_pdb_supplemental_side_entry(
        &ordinary.entries[0]
    ));
}

#[test]
fn transition_pdb_parser_accepts_dynamic_numeric_longhands() {
    let shorthand = parse_style_property_entries_with_base(
        "transition",
        "display 3s ease-in-out 1s allow-discrete, opacity",
        true,
        None,
    )
    .expect("base parser should route transition shorthand through PDB");
    for longhand in transition_shorthand_longhands() {
        assert!(
            shorthand.affected_names.iter().any(|name| name == longhand),
            "base parser transition should affect {longhand}"
        );
    }
    assert!(
        shorthand.entries.iter().any(|entry| {
            entry.name == "transition-duration" && entry.value == "3s, 0s" && entry.priority
        }),
        "base parser transition should retain PDB longhand projection"
    );
    assert!(
        shorthand.entries.iter().any(|entry| {
            entry.name == "transition-behavior"
                && entry.value == "allow-discrete, normal"
                && entry.priority
        }),
        "base parser transition should include behavior longhand projection"
    );

    let duration = parse_style_property_entries_with_pdb(
        "transition-duration",
        "calc(10s + (sign(2cqw - 10px) * 5s))",
        false,
    )
    .expect("dynamic transition-duration should parse for PDB-backed CSSOM");
    assert_eq!(duration.entries.len(), 1);
    assert_eq!(duration.entries[0].name, "transition-duration");
    assert_eq!(
        duration.entries[0].value,
        "calc(10s + (5s * sign(2cqw - 10px)))"
    );

    let timing = parse_style_property_entries_with_pdb(
        "transition-timing-function",
        "steps(calc(2 * sibling-index()), jump-none)",
        false,
    )
    .expect("dynamic transition-timing-function should parse for PDB-backed CSSOM");
    assert_eq!(timing.entries.len(), 1);
    assert_eq!(timing.entries[0].name, "transition-timing-function");
    assert_eq!(
        timing.entries[0].value,
        "steps(calc(2 * sibling-index()), jump-none)"
    );

    let base_duration = parse_style_property_entries_with_base(
        "transition-duration",
        "calc(10s + (sign(2cqw - 10px) * 5s))",
        false,
        None,
    )
    .expect("base parser should route dynamic transition-duration through PDB");
    assert_eq!(base_duration.entries.len(), 1);
    assert_eq!(base_duration.entries[0].name, "transition-duration");
    assert_eq!(
        base_duration.entries[0].value,
        "calc(10s + (5s * sign(2cqw - 10px)))"
    );
    assert!(!style_entry_is_pdb_supplemental_side_entry(
        &base_duration.entries[0]
    ));

    for (property, value) in [
        ("transition", "1s 2s 3s"),
        ("transition-duration", "-2s"),
        ("transition-property", "none, width"),
    ] {
        assert!(
            parse_style_property_entries_with_base(property, value, false, None).is_none(),
            "{property}: {value} should be rejected by the PDB write boundary"
        );
    }
}

#[test]
fn base_parser_routes_remaining_pdb_families_through_pdb() {
    let animation = parse_style_property_entries_with_base(
        "animation",
        "fade paused both reverse 3 1s 2s linear",
        true,
        None,
    )
    .expect("base parser should route animation shorthand through PDB");
    for longhand in animation_shorthand_longhands() {
        assert!(
            animation.affected_names.iter().any(|name| name == longhand),
            "base parser animation should affect {longhand}"
        );
    }
    for reset_only in [
        "animation-timeline",
        "animation-range-start",
        "animation-range-end",
    ] {
        assert!(
            animation
                .entries
                .iter()
                .any(|entry| entry.name == reset_only && entry.priority),
            "base parser animation should keep reset-only {reset_only} entries"
        );
    }

    let dynamic_duration = parse_style_property_entries_with_base(
        "animation-duration",
        "calc(10s + (sign(2cqw - 10px) * 5s))",
        false,
        None,
    )
    .expect("base parser should route dynamic animation-duration through PDB");
    assert_eq!(dynamic_duration.entries.len(), 1);
    assert_eq!(dynamic_duration.entries[0].name, "animation-duration");
    assert_eq!(
        dynamic_duration.entries[0].value,
        "calc(10s + (5s * sign(2cqw - 10px)))"
    );
    assert!(!style_entry_is_pdb_supplemental_side_entry(
        &dynamic_duration.entries[0]
    ));

    let font = parse_style_property_entries_with_base(
        "font",
        "italic small-caps 700 16px / 2 Ahem",
        true,
        None,
    )
    .expect("base parser should route font shorthand through PDB");
    for longhand in font_shorthand_longhands() {
        assert!(
            font.affected_names.iter().any(|name| name == longhand),
            "base parser font should affect {longhand}"
        );
    }
    assert!(style_entry_is_pdb_safe(&StyleEntry {
        name: "font".to_owned(),
        value: "italic small-caps 700 16px / 2 Ahem".to_owned(),
        priority: true,
    }));

    let stroke =
        parse_style_property_entries_with_base("-webkit-text-stroke", "1px red", true, None)
            .expect("base parser should route -webkit-text-stroke through PDB");
    assert_eq!(
        stroke
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.value.as_str(), entry.priority))
            .collect::<Vec<_>>(),
        [
            ("-webkit-text-stroke-width", "1px", true),
            ("-webkit-text-stroke-color", "red", true),
        ]
    );

    for (property, value) in [
        ("animation", "1s 2s 3s"),
        ("animation-duration", "-1s"),
        ("font", "16px"),
        ("-webkit-text-stroke", "banana red"),
    ] {
        assert!(
            parse_style_property_entries_with_base(property, value, false, None).is_none(),
            "{property}: {value} should be rejected by the PDB write boundary"
        );
    }
}

#[test]
fn transition_shorthand_query_uses_pdb_longhand_state() {
    let mut block = moli_css_parse::parse_declaration_block(
        "transition: display 3s ease-in-out 1s allow-discrete, opacity !important;",
    );
    let projection = block.set_property_with_projection("transition-duration", "4s, 5s", true);
    assert_ne!(
        projection.set_result,
        moli_css_parse::CssSetResult::ParseError
    );

    assert_eq!(
        pdb_property_value_for_cssom_query_with_side_entries(&block, "transition", &[]).as_deref(),
        Some("display 4s ease-in-out 1s allow-discrete, opacity 5s")
    );
    assert_eq!(
        pdb_property_priority_for_cssom_query_with_side_entries(&block, "transition", &[]),
        Some(true)
    );
}

#[test]
fn animation_pdb_parser_expands_shorthand_and_reset_only_entries() {
    let parsed = parse_style_property_entries_with_pdb(
        "animation",
        "fade paused both reverse 3 1s 2s linear",
        true,
    )
    .expect("animation shorthand should parse through PDB");
    let entries = parsed
        .entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.value.as_str(), entry.priority))
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        [
            ("animation-duration", "1s", true),
            ("animation-timing-function", "linear", true),
            ("animation-delay", "2s", true),
            ("animation-iteration-count", "3", true),
            ("animation-direction", "reverse", true),
            ("animation-fill-mode", "both", true),
            ("animation-play-state", "paused", true),
            ("animation-name", "fade", true),
            ("animation-timeline", "auto", true),
            ("animation-range-start", "normal", true),
            ("animation-range-end", "normal", true)
        ]
    );
    assert_eq!(
        parsed.affected_names,
        [
            "animation",
            "animation-duration",
            "animation-timing-function",
            "animation-delay",
            "animation-iteration-count",
            "animation-direction",
            "animation-fill-mode",
            "animation-play-state",
            "animation-name",
            "animation-timeline",
            "animation-range-start",
            "animation-range-end"
        ]
    );

    let range =
        parse_style_property_entries_with_pdb("animation-range", "entry 10% exit 20%", false)
            .expect("animation-range shorthand should parse through PDB");
    assert_eq!(
        range
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.value.as_str()))
            .collect::<Vec<_>>(),
        [
            ("animation-range-start", "entry 10%"),
            ("animation-range-end", "exit 20%")
        ]
    );

    let timeline = parse_style_property_entries_with_pdb("animation-timeline", "auto", false)
        .expect("reset-only animation longhands should parse through PDB supplementals");
    assert_eq!(
        timeline
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.value.as_str()))
            .collect::<Vec<_>>(),
        [("animation-timeline", "auto")]
    );
    let range_start =
        parse_style_property_entries_with_pdb("animation-range-start", "normal", false)
            .expect("animation-range-start reset value should parse through PDB supplementals");
    assert_eq!(range_start.entries[0].value, "normal");
}

#[test]
fn css_color_properties_use_pdb_entries() {
    for property in ["accent-color", "background-color", "caret-color", "color"] {
        let parsed = parse_style_property_entries_for_cssom_write(
            property,
            "rgb(0 128 0 / 50%)",
            false,
            None,
        )
        .unwrap_or_else(|| panic!("{property} should accept a valid rgb color"));
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].name, property);
        assert_eq!(parsed.entries[0].value, "rgba(0, 128, 0, 0.5)");
        assert!(
            parse_style_property_entries_with_pdb(property, "rgb(0 128 0 / 50%)", false).is_some(),
            "{property} should be owned by PDB for CSSOM color writes"
        );
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
        assert!(
            parse_style_property_entries_for_cssom_write(
                property,
                "rgb(clamp(10, none, 20) 0 0)",
                false,
                None,
            )
            .is_none(),
            "{property} should reject invalid math inside rgb()"
        );
    }

    for (property, value) in [("accent-color", "auto"), ("caret-color", "auto")] {
        let parsed = parse_style_property_entries_for_cssom_write(property, value, true, None)
            .unwrap_or_else(|| panic!("{property}: {value} should parse through PDB"));
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].name, property);
        assert_eq!(parsed.entries[0].value, value);
        assert!(parsed.entries[0].priority);
        assert!(parse_style_property_entries_with_pdb(property, value, true).is_some());
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
    }
}

#[test]
fn background_image_serializes_resolution_math_with_stylo_parser() {
    let parsed = parse_style_property_entries_with_base(
        "background-image",
        r#"image-set(url("") calc(1x * NaN))"#,
        false,
        None,
    )
    .expect("valid image-set resolution math should parse");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].name, "background-image");
    assert_eq!(
        parsed.entries[0].value,
        r#"image-set(url("") calc(NaN * 1dppx))"#
    );
}

#[test]
fn pdb_parser_accepts_gap_shorthand_entries() {
    let block = moli_css_parse::parse_declaration_block("gap: 10px 10px;");
    assert_eq!(block.property_value("gap").as_deref(), Some("10px"));

    let parsed = parse_style_property_entries_with_pdb("gap", "10px 10px", false)
        .expect("gap shorthand should parse through PDB");
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].name, "row-gap");
    assert_eq!(parsed.entries[0].value, "10px");
    assert_eq!(parsed.entries[1].name, "column-gap");
    assert_eq!(parsed.entries[1].value, "10px");

    for name in ["row-gap", "column-gap"] {
        let parsed = parse_style_property_entries_for_cssom_write(name, "567px", false, None)
            .unwrap_or_else(|| panic!("{name} should parse through PDB"));
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].name, name);
        assert_eq!(parsed.entries[0].value, "567px");
        assert!(
            parse_style_property_entries_for_cssom_write(name, "1234", false, None).is_none(),
            "{name} should reject non-zero unitless CSSOM lengths"
        );
    }
}

#[test]
fn pdb_affected_names_cover_shorthand_families() {
    fn assert_affected_names_include(property: &str, expected: &[&str]) {
        let affected_names = style_property_affected_names_with_pdb(property)
            .unwrap_or_else(|| panic!("{property} should have PDB affected names"));
        for expected_name in expected {
            assert!(
                affected_names
                    .iter()
                    .any(|affected_name| affected_name == expected_name),
                "{property} should affect {expected_name}; got {affected_names:?}"
            );
        }
    }

    let font_affected = style_property_affected_names_with_pdb("font")
        .expect("font should have PDB affected names");
    for expected_name in font_shorthand_longhands()
        .iter()
        .copied()
        .chain(["font", "font-variant"])
    {
        assert!(
            font_affected
                .iter()
                .any(|affected| affected == expected_name),
            "font should affect {expected_name}; got {font_affected:?}"
        );
    }

    let font_variant_affected = style_property_affected_names_with_pdb("font-variant")
        .expect("font-variant should have PDB affected names");
    for expected_name in font_variant_longhands()
        .iter()
        .copied()
        .chain(["font-variant"])
    {
        assert!(
            font_variant_affected
                .iter()
                .any(|affected| affected == expected_name),
            "font-variant should affect {expected_name}; got {font_variant_affected:?}"
        );
    }

    assert_affected_names_include(
        "animation",
        &[
            "animation",
            "animation-name",
            "animation-duration",
            "animation-timeline",
            "animation-range-start",
            "animation-range-end",
        ],
    );
    assert_affected_names_include(
        "border",
        &[
            "border",
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
            "border-image",
        ],
    );
    assert_affected_names_include(
        "overscroll-behavior",
        &[
            "overscroll-behavior",
            "overscroll-behavior-x",
            "overscroll-behavior-y",
        ],
    );
    assert_eq!(
        style_property_affected_names_with_pdb("overscroll-behavior-block"),
        Some(vec!["overscroll-behavior-block".to_owned()])
    );
    assert_eq!(
        style_property_affected_names_with_pdb("overscroll-behavior-inline"),
        Some(vec!["overscroll-behavior-inline".to_owned()])
    );
}

#[test]
fn css_ui_compat_longhands_use_pdb_for_unprefixed_entries() {
    for (property, value) in [
        ("appearance", "auto"),
        ("-webkit-appearance", "auto"),
        ("backface-visibility", "visible"),
        ("background-clip", "text"),
        ("background-origin", "content-box"),
        ("order", "2"),
        ("transform-style", "preserve-3d"),
        ("user-select", "none"),
        ("-webkit-user-select", "text"),
        ("color-adjust", "economy"),
        ("forced-color-adjust", "preserve-parent-color"),
        ("print-color-adjust", "exact"),
        ("-webkit-text-fill-color", "red"),
    ] {
        assert!(
            style_entry_is_pdb_safe(&StyleEntry {
                name: property.to_owned(),
                value: value.to_owned(),
                priority: false,
            }),
            "{property} should be owned by Stylo/PDB"
        );
        let parsed = parse_style_property_entries_with_pdb(property, value, false)
            .unwrap_or_else(|| panic!("{property} should parse through PDB"));
        assert!(
            !parsed.entries.is_empty(),
            "{property} should produce PDB entries"
        );
    }

    let property = "-webkit-transform-origin";
    assert!(
        !style_entry_is_pdb_safe(&StyleEntry {
            name: property.to_owned(),
            value: "20px 30px".to_owned(),
            priority: false,
        }),
        "{property} stays on the prefixed compatibility side-table path"
    );
    assert!(
        !known_style_property("-moz-user-select"),
        "-moz-user-select should not stay exposed as a Chromium-compatible side-table property"
    );
    assert!(
        parse_style_property_entries_for_cssom_write("-moz-user-select", "none", false, None)
            .is_none(),
        "-moz-user-select CSSOM writes should be rejected"
    );
}

#[test]
fn webkit_transform_origin_side_entry_uses_pdb_validation_gate() {
    assert!(
        !style_entry_is_pdb_safe(&StyleEntry {
            name: "-webkit-transform-origin".to_owned(),
            value: "20px 30px".to_owned(),
            priority: false,
        }),
        "-webkit-transform-origin stays on the prefixed compatibility side-table path"
    );

    let parsed = parse_style_property_entries_for_cssom_write(
        "-webkit-transform-origin",
        "20px 30px",
        true,
        None,
    )
    .expect("valid transform-origin grammar should pass the compat gate");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].name, "-webkit-transform-origin");
    assert_eq!(parsed.entries[0].value, "20px 30px");
    assert!(parsed.entries[0].priority);

    assert!(
        parse_style_property_entries_for_cssom_write(
            "-webkit-transform-origin",
            "banana",
            false,
            None,
        )
        .is_none(),
        "invalid transform-origin grammar should not fall through to raw side-entry storage"
    );
}

#[test]
fn lightweight_standard_property_candidates_parse_through_pdb() {
    for (property, value) in [
        ("aspect-ratio", "1 / 2"),
        ("baseline-shift", "super"),
        ("background-position", "left top"),
        ("background-repeat", "repeat-x"),
        ("border-bottom-color", "red"),
        ("border-bottom-style", "dashed"),
        ("border-left-color", "red"),
        ("border-left-style", "dashed"),
        ("border-right-color", "red"),
        ("border-right-style", "dashed"),
        ("border-top-color", "red"),
        ("border-top-style", "dashed"),
        ("border-block-end-color", "red"),
        ("border-block-start-color", "red"),
        ("border-inline-end-color", "red"),
        ("border-inline-start-color", "red"),
        ("direction", "rtl"),
        ("flex-flow", "column wrap"),
        ("grid-column-start", "span 2"),
        ("grid-column-end", "3"),
        ("justify-self", "safe center"),
        ("perspective", "12px"),
        ("place-content", "center start"),
        ("reading-flow", "grid-order"),
        ("reading-order", "-2"),
        ("word-spacing", "2px"),
        ("writing-mode", "vertical-rl"),
    ] {
        let parsed = parse_style_property_entries_for_cssom_write(property, value, false, None)
            .unwrap_or_else(|| panic!("{property}: {value} should parse through PDB"));
        assert!(
            !parsed.entries.is_empty(),
            "{property}: {value} should produce PDB entries"
        );
        assert!(
            style_entry_is_pdb_safe(&StyleEntry {
                name: property.to_owned(),
                value: value.to_owned(),
                priority: false,
            }),
            "{property}: {value} should be PDB-safe"
        );
    }

    for (property, value) in [
        ("border-block-start-color", "not-a-color"),
        ("border-inline-end-color", "not-a-color"),
        ("direction", "sideways"),
        ("reading-flow", "auto"),
        ("reading-order", "1.5"),
        ("writing-mode", "horizontal"),
    ] {
        assert!(
            parse_style_property_entries_for_cssom_write(property, value, false, None).is_none(),
            "{property}: {value} should be rejected by the PDB write boundary"
        );
    }
}

#[test]
fn structured_properties_use_pdb_entries() {
    for (name, value) in [
        ("appearance", "auto"),
        ("background-image", r#"url("https://example.test/img.png")"#),
        ("background-blend-mode", "multiply"),
        ("color-adjust", "exact"),
        ("color-scheme", "dark only"),
        ("column-rule-width", "0"),
        ("column-width", "0"),
        ("content", "\"x\""),
        ("forced-color-adjust", "preserve-parent-color"),
        ("isolation", "isolate"),
        ("mix-blend-mode", "multiply"),
        ("orphans", "2"),
        ("overscroll-behavior-block", "contain"),
        ("overscroll-behavior-inline", "none"),
        ("overscroll-behavior-x", "contain"),
        ("overscroll-behavior-y", "none"),
        ("print-color-adjust", "exact"),
        ("quotes", "\"a\" \"b\""),
        ("scrollbar-color", "auto"),
        ("scrollbar-width", "thin"),
        ("scroll-margin-top", "0"),
        ("scroll-padding-bottom", "0"),
        ("scroll-snap-align", "start start"),
        ("shape-margin", "0"),
        ("text-shadow", "red 1px 2px 3px"),
        ("text-underline-offset", "1px"),
        ("text-underline-position", "under"),
        ("user-select", "none"),
        ("will-change", "transform"),
        ("widows", "3"),
        ("zoom", "1.5"),
    ] {
        let parsed = parse_style_property_entries_for_cssom_write(name, value, false, None)
            .unwrap_or_else(|| panic!("{name} should parse through PDB"));
        assert_eq!(parsed.entries.len(), 1);
        let expected_name = if name == "color-adjust" {
            "print-color-adjust"
        } else {
            name
        };
        assert_eq!(parsed.entries[0].name, expected_name);
        assert!(parse_style_property_entries_with_pdb(name, value, false).is_some());
        assert!(style_entry_is_pdb_safe(&StyleEntry {
            name: expected_name.to_owned(),
            value: parsed.entries[0].value.clone(),
            priority: false,
        }));
    }

    let snap = parse_style_property_entries_for_cssom_write(
        "scroll-snap-align",
        "start invalid",
        false,
        None,
    );
    assert!(snap.is_none());
}

#[test]
fn text_shadow_cssom_write_uses_pdb_serialization() {
    let parsed =
        parse_style_property_entries_for_cssom_write("text-shadow", "1px 2px 3px red", false, None)
            .expect("text-shadow should parse through PDB");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].name, "text-shadow");
    assert_eq!(parsed.entries[0].value, "red 1px 2px 3px");
    assert!(
        parse_style_property_entries_with_pdb("text-shadow", "1px 2px 3px red", false,).is_some()
    );
    assert!(style_entry_is_pdb_safe(&parsed.entries[0]));

    let inline =
        parse_style_property_entries_with_base("text-shadow", "1px 2px 3px red", false, None)
            .expect("text-shadow should parse through the strict Stylo path");
    assert_eq!(inline.entries.len(), 1);
    assert_eq!(inline.entries[0].name, "text-shadow");
    assert_eq!(inline.entries[0].value, parsed.entries[0].value);
}

#[test]
fn background_image_image_set_uses_pdb_storage() {
    let value = r#"image-set(url("") calc(1x * NaN))"#;
    let parsed =
        parse_style_property_entries_for_cssom_write("background-image", value, false, None)
            .expect("valid image-set resolution math should parse");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].name, "background-image");
    assert_eq!(
        parsed.entries[0].value,
        r#"image-set(url("") calc(NaN * 1dppx))"#
    );
    assert!(
        cssom_style_property_write_uses_pdb("background-image", value),
        "image-set should use PDB once Stylo mutation exposes the same CSSOM surface"
    );
    assert!(
        style_entry_is_pdb_safe(&parsed.entries[0]),
        "image-set should be promoted to PDB storage after equivalent serialization is proven"
    );
    let pdb = parse_style_property_entries_with_pdb("background-image", value, false)
        .expect("image-set should parse through PDB");
    assert_eq!(pdb.entries.len(), parsed.entries.len());
    assert_eq!(pdb.entries[0].name, parsed.entries[0].name);
    assert_eq!(pdb.entries[0].value, parsed.entries[0].value);
    assert_eq!(pdb.entries[0].priority, parsed.entries[0].priority);
}

#[test]
fn zoom_uses_pdb_for_cssom_compatible_values() {
    for value in ["normal", "100%", "0", "calc(1 - 0.5)"] {
        let parsed = parse_style_property_entries_for_cssom_write("zoom", value, false, None)
            .unwrap_or_else(|| panic!("zoom: {value} should parse through PDB"));
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].name, "zoom");
        let stylo = stylo_pdb_entries_for_property("zoom", value, false)
            .unwrap_or_else(|| panic!("zoom: {value} should be accepted by Stylo/PDB"));
        assert_eq!(stylo.entries.len(), 1);
        assert_eq!(stylo.entries[0].name, "zoom");
        assert_eq!(stylo.entries[0].value, parsed.entries[0].value);
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
        assert!(
            !style_entry_is_pdb_supplemental_side_entry(&parsed.entries[0]),
            "zoom: {value} should stay only in the PDB block"
        );
    }

    let dynamic = parse_style_property_entries_for_cssom_write(
        "zoom",
        "calc(sign(1em - 1px) * 2%)",
        false,
        None,
    )
    .expect("dynamic zoom should stay accepted for CSSOM compat");
    assert_eq!(dynamic.entries.len(), 1);
    assert_eq!(dynamic.entries[0].name, "zoom");
    assert_eq!(dynamic.entries[0].value, "calc(2% * sign(1em - 1px))");
    assert!(!style_entry_is_pdb_supplemental_side_entry(
        &dynamic.entries[0]
    ));
}

#[test]
fn grid_column_shorthand_uses_pdb_entries() {
    let parsed = parse_style_property_entries_for_cssom_write("grid-column", "1 / 3", true, None)
        .expect("grid-column should parse through PDB");
    assert_eq!(parsed.affected_names[0], "grid-column");
    assert!(
        parsed
            .affected_names
            .contains(&"grid-column-start".to_owned())
    );
    assert!(
        parsed
            .affected_names
            .contains(&"grid-column-end".to_owned())
    );
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].name, "grid-column-start");
    assert_eq!(parsed.entries[0].value, "1");
    assert!(parsed.entries[0].priority);
    assert_eq!(parsed.entries[1].name, "grid-column-end");
    assert_eq!(parsed.entries[1].value, "3");
    assert!(parsed.entries[1].priority);
    assert!(parse_style_property_entries_with_pdb("grid-column", "1 / 3", true).is_some());
}

#[test]
fn list_style_shorthand_uses_pdb_entries() {
    let parsed =
        parse_style_property_entries_for_cssom_write("list-style", "inside disc", false, None)
            .expect("list-style should parse through PDB");
    assert_eq!(parsed.affected_names[0], "list-style");
    assert_eq!(parsed.entries.len(), 3);
    assert_eq!(parsed.entries[0].name, "list-style-position");
    assert_eq!(parsed.entries[0].value, "inside");
    assert_eq!(parsed.entries[1].name, "list-style-image");
    assert_eq!(parsed.entries[1].value, "none");
    assert_eq!(parsed.entries[2].name, "list-style-type");
    assert_eq!(parsed.entries[2].value, "disc");
    assert!(parse_style_property_entries_with_pdb("list-style", "inside disc", false).is_some());
}

#[test]
fn remaining_structured_longhands_use_pdb_entries() {
    for (name, input, expected) in [
        ("alignment-baseline", "alphabetic", "alphabetic"),
        ("background-attachment", "local", "local"),
        ("baseline-source", "first", "first"),
        ("bookmark-level", "1", "1"),
        ("bookmark-state", "closed", "closed"),
        ("border-collapse", "collapse", "collapse"),
        ("caption-side", "bottom", "bottom"),
        ("clear", "both", "both"),
        (
            "clip",
            "rect(0px, 1px, 2px, 3px)",
            "rect(0px, 1px, 2px, 3px)",
        ),
        ("empty-cells", "hide", "hide"),
        (
            "link-parameters",
            "param(--a, orange), param(--b)",
            "param(--a, orange), param(--b)",
        ),
        ("list-style-position", "inside", "inside"),
        ("list-style-type", "upper-alpha", "upper-alpha"),
        ("table-layout", "fixed", "fixed"),
        (
            "text-size-adjust",
            "calc(10% * sibling-index())",
            "calc(10% * sibling-index())",
        ),
        ("text-transform", "uppercase", "uppercase"),
    ] {
        assert!(
            cssom_style_property_write_uses_pdb(name, input),
            "{name} should be PDB-backed for CSSOM writes"
        );
        let parsed = parse_style_property_entries_for_cssom_write(name, input, true, None)
            .unwrap_or_else(|| panic!("{name}: {input} should parse through PDB"));
        assert_eq!(parsed.entries.len(), 1, "{name}: {input}");
        assert_eq!(parsed.entries[0].name, name, "{name}: {input}");
        assert_eq!(parsed.entries[0].value, expected, "{name}: {input}");
        assert!(parsed.entries[0].priority, "{name}: {input}");
        assert_eq!(parsed.affected_names, vec![name.to_owned()]);
        assert!(
            parse_style_property_entries_with_pdb(name, input, true).is_some(),
            "{name}: {input} should parse directly through PDB"
        );
        assert!(
            style_entry_is_pdb_safe(&parsed.entries[0]),
            "{name}: {input} should stay PDB-safe"
        );
    }

    let text_size = parse_style_property_entries_for_cssom_write(
        "text-size-adjust",
        "calc(10% + 5%)",
        false,
        None,
    )
    .expect("static text-size-adjust calc should parse through PDB");
    assert_eq!(text_size.entries[0].value, "calc(15%)");

    let link_empty = parse_style_property_entries_for_cssom_write(
        "link-parameters",
        "param(--a, )",
        false,
        None,
    )
    .expect("empty link-parameters fallback should parse through PDB");
    assert_eq!(link_empty.entries[0].value, "param(--a, )");

    let link_eof =
        parse_style_property_entries_for_cssom_write("link-parameters", "param(--a", false, None)
            .expect("EOF-recovered link-parameters function should parse through PDB");
    assert_eq!(link_eof.entries[0].value, "param(--a)");

    assert!(
        parse_style_property_entries_for_cssom_write("color", "red; width: 1px", false, None)
            .is_none(),
        "CSSOM value fragments must not be parsed as declaration source"
    );
}

#[test]
fn base_fallback_routes_structured_pdb_properties_through_pdb() {
    fn assert_base_matches_pdb(property: &str, value: &str) {
        let base = parse_style_property_entries_with_base(property, value, true, None)
            .unwrap_or_else(|| panic!("{property}: {value} should parse through base fallback"));
        let direct = parse_style_property_entries_with_pdb(property, value, true)
            .unwrap_or_else(|| panic!("{property}: {value} should parse directly through PDB"));
        assert_eq!(
            base.affected_names, direct.affected_names,
            "{property}: {value} should use PDB affected names in base fallback"
        );
        assert_eq!(
            base.entries
                .iter()
                .map(|entry| (entry.name.as_str(), entry.value.as_str(), entry.priority))
                .collect::<Vec<_>>(),
            direct
                .entries
                .iter()
                .map(|entry| (entry.name.as_str(), entry.value.as_str(), entry.priority))
                .collect::<Vec<_>>(),
            "{property}: {value} base fallback output should match direct PDB output"
        );
        assert!(
            base.entries.iter().all(style_entry_is_pdb_safe),
            "{property}: {value} base fallback entries should stay PDB-safe"
        );
    }

    for (property, value) in [
        ("align-content", "first baseline"),
        ("align-items", "first baseline"),
        ("align-self", "first baseline"),
        ("background-size", "calc(10px + 5px) 20px"),
        ("color", "rgb(0 128 0 / 50%)"),
        ("color-scheme", "dark only"),
        ("column-rule-width", "0"),
        ("column-width", "0"),
        ("content", "'string'"),
        ("gap", "10px 10px"),
        ("grid-column", "1 / 3"),
        ("justify-self", "safe center"),
        ("link-parameters", "param(--a"),
        ("list-style", "inside disc"),
        ("orphans", "2"),
        ("overscroll-behavior", "chain chain"),
        ("page-break-after", "always"),
        ("place-content", "center center"),
        ("scroll-margin-top", "0"),
        ("scroll-padding-bottom", "0"),
        ("scroll-snap-align", "start start"),
        ("shape-margin", "0"),
        ("text-shadow", "1px 2px 3px red"),
        ("text-size-adjust", "calc(10% + 5%)"),
        ("will-change", "transform"),
        ("widows", "3"),
        ("width", "calc(10px + 1vmin + 10%)"),
        ("zoom", "calc(1 - 0.5)"),
    ] {
        assert_base_matches_pdb(property, value);
    }

    for (property, value) in [
        ("color", "red; width: 1px"),
        ("column-rule-width", "-1px"),
        ("column-width", "-1px"),
        ("link-parameters", "param(-a)"),
        ("scroll-padding-bottom", "-1px"),
        ("scroll-snap-align", "start invalid"),
        ("shape-margin", "-1px"),
        ("text-size-adjust", "10px"),
        ("width", "calc(5px / 1px)"),
    ] {
        assert!(
            parse_style_property_entries_with_base(property, value, false, None).is_none(),
            "{property}: {value} should be rejected by the PDB-backed base fallback"
        );
    }
}

#[test]
fn remaining_structured_longhands_reject_invalid_values_with_pdb() {
    for (name, value) in [
        ("bookmark-level", "0"),
        ("bookmark-state", "none"),
        ("text-size-adjust", "-100%"),
        ("text-size-adjust", "10px"),
        ("link-parameters", "param(-a)"),
        ("link-parameters", "param(--a red)"),
        ("link-parameters", "param(--a, red) param(--b, blue)"),
    ] {
        assert!(
            parse_style_property_entries_for_cssom_write(name, value, false, None).is_none(),
            "{name}: {value} should be rejected by CSSOM write parsing"
        );
        assert!(
            parse_style_property_entries_with_pdb(name, value, false).is_none(),
            "{name}: {value} should be rejected by direct PDB parsing"
        );
    }
}

#[test]
fn overflow_overlay_uses_pdb_supplemental_cssom_path() {
    assert!(parse_style_property_entries_with_base("overflow", "banana", false, None).is_none());

    let parsed = parse_style_property_entries_for_cssom_write("overflow-x", "overlay", false, None)
        .expect("overflow overlay should remain accepted for CSSOM compat");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].name, "overflow-x");
    assert_eq!(parsed.entries[0].value, "overlay");
    assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
    assert!(style_entry_is_pdb_supplemental_side_entry(
        &parsed.entries[0]
    ));

    let parsed =
        parse_style_property_entries_for_cssom_write("overflow", "overlay hidden", false, None)
            .expect("overflow shorthand should preserve overlay for CSSOM compat");
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].name, "overflow-x");
    assert_eq!(parsed.entries[0].value, "overlay");
    assert_eq!(parsed.entries[1].name, "overflow-y");
    assert_eq!(parsed.entries[1].value, "hidden");
    assert!(style_entry_is_pdb_supplemental_side_entry(
        &parsed.entries[0]
    ));
    assert!(!style_entry_is_pdb_supplemental_side_entry(
        &parsed.entries[1]
    ));
}

#[test]
fn css_variable_specified_values_bypass_structured_property_expansion() {
    let margin = parse_style_property_entries_with_base("margin", "var(--prop)", true, None)
        .expect("valid var() margin shorthand should parse as specified value");
    assert_eq!(margin.entries.len(), 1);
    assert_eq!(margin.entries[0].name, "margin");
    assert_eq!(margin.entries[0].value, "var(--prop)");
    assert!(margin.entries[0].priority);
    assert_eq!(margin.affected_names, ["margin"]);

    assert!(parse_style_property_entries_with_base("width", "var(--x ())", false, None).is_none());
    assert!(
        parse_style_property_entries_with_base("expando", "var(--prop)", false, None).is_none()
    );
}

#[test]
fn custom_property_entries_preserve_empty_specified_value_semantics() {
    let empty = parse_style_property_entries_with_base("--var", "", false, None)
        .expect("empty custom property value should parse");
    assert_eq!(empty.entries[0].name, "--var");
    assert_eq!(empty.entries[0].value, "");

    let whitespace = parse_style_property_entries_with_base("--var", "  ", false, None)
        .expect("whitespace custom property value should parse");
    assert_eq!(whitespace.entries[0].value, "");

    let value = parse_style_property_entries_with_base("--var", " value  ", false, None)
        .expect("non-empty custom property value should parse");
    assert_eq!(value.entries[0].value, "value");

    assert!(
        parse_style_property_entries_for_cssom_write("--var", "a;b", false, None).is_none(),
        "CSSOM custom property values reject bare top-level semicolons"
    );
    let escaped_semicolon =
        parse_style_property_entries_for_cssom_write("--var", r#"a\;b"#, false, None)
            .expect("CSSOM custom property values accept escaped top-level semicolons");
    assert_eq!(escaped_semicolon.entries[0].value, r#"a\;b"#);
    assert!(
        parse_style_property_entries_for_cssom_write("--var", r#"Hello\; world!"#, false, None)
            .is_none(),
        "CSSOM custom property values reject bare priority delimiters"
    );
    let escaped_priority =
        parse_style_property_entries_for_cssom_write("--var", r#"Hello\; world\!"#, false, None)
            .expect("CSSOM custom property values accept escaped priority delimiters");
    assert_eq!(escaped_priority.entries[0].value, r#"Hello\; world\!"#);

    assert!(parse_style_property_entries_with_base("--", "value", false, None).is_none());
    assert!(parse_style_property_entries_with_base("--var name", "value", false, None).is_none());
}

#[test]
fn custom_property_entries_accept_ident_var_reference_names() {
    let parsed = parse_style_property_entries_with_base(
        "--var-with-ident",
        r#"var(ident("--myprop" calc(3 * sign(1em - 1px))), FAIL)"#,
        false,
        None,
    )
    .expect("custom property value should preserve ident() var reference names");
    assert_eq!(parsed.entries[0].name, "--var-with-ident");
    assert_eq!(
        parsed.entries[0].value,
        r#"var(ident("--myprop" calc(3 * sign(1em - 1px))), FAIL)"#
    );
}

#[test]
fn animation_timing_function_parser_preserves_linear_round_trip_percent_precision() {
    let parsed = parse_style_property_entries_with_base(
            "animation-timing-function",
            "linear(0 0%, 1.3 11.111111%, 1 22.222222%, 0.92 33.333333%, 1 44.444444%, 0.99 55.555556%, 1 66.666667%, 1.004 77.777778%, 0.998 88.888889%, 1 100%, 1 100%)",
            false,
            None,
        )
        .expect("linear easing should parse");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].name, "animation-timing-function");
    assert_eq!(
        parsed.entries[0].value,
        "linear(0 0%, 1.3 11.111111%, 1 22.222222%, 0.92 33.333333%, 1 44.444444%, 0.99 55.555556%, 1 66.666667%, 1.004 77.777778%, 0.998 88.888889%, 1 100%, 1 100%)"
    );
}

#[test]
fn content_alt_counters_use_stylo_declaration_blocks() {
    for (input, expected) in [
        ("\"\" / counter(cnt)", "\"\" / counter(cnt)"),
        (
            "\"regular text\" / \"alt text 1\" counter(cnt) \"alt text 2\"",
            "\"regular text\" / \"alt text 1\" counter(cnt) \"alt text 2\"",
        ),
        (
            "\"regular text\" / counter(cnt) \"alt text\"",
            "\"regular text\" / counter(cnt) \"alt text\"",
        ),
        (
            "\"regular text\" / counters(chapter, \".\", DECIMAL)",
            "\"regular text\" / counters(chapter, \".\")",
        ),
        (
            "\"main / label\" / /* alt */ counter(cnt)",
            "\"main / label\" / counter(cnt)",
        ),
    ] {
        let parsed = parse_style_property_entries_for_cssom_write("content", input, true, None)
            .unwrap_or_else(|| panic!("content: {input} should parse"));
        assert_eq!(parsed.entries.len(), 1, "content: {input}");
        assert_eq!(parsed.entries[0].name, "content", "content: {input}");
        assert_eq!(parsed.entries[0].value, expected, "content: {input}");
        assert!(parsed.entries[0].priority, "content: {input}");
        assert_eq!(parsed.affected_names, vec!["content".to_owned()]);
        assert!(style_entry_is_pdb_safe(&parsed.entries[0]));
        assert!(
            !style_entry_is_pdb_supplemental_side_entry(&parsed.entries[0]),
            "content: {input} should use the native Stylo declaration block"
        );
    }

    for invalid in [
        "none / counter(cnt)",
        "\"\" / counter()",
        "\"\" / url(alt.svg) counter(cnt)",
        "\"\" / open-quote counter(cnt)",
        "\"\" / counter(cnt) / \"extra\"",
        "\"\" / counter(cnt) }",
    ] {
        assert!(
            parse_style_property_entries_for_cssom_write("content", invalid, false, None).is_none(),
            "content: {invalid} should remain invalid"
        );
    }

    let ordinary = parse_style_property_entries_for_cssom_write(
        "content",
        "\"regular text\" / \"alt text\"",
        false,
        None,
    )
    .expect("ordinary string alt text should remain Stylo-backed");
    assert!(!style_entry_is_pdb_supplemental_side_entry(
        &ordinary.entries[0]
    ));
}
