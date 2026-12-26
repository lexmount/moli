//! CSSOM operations on native stylesheets and declarations.

use std::borrow::Cow;

use crate::{CssNativeStylesheet, CssRuleInsertError};
use cssparser::Parser;
use style::{
    context::QuirksMode,
    custom_properties::AttrTaint,
    font_face::{DescriptorId, Descriptors},
    parser::{Parse, ParserContext},
    servo_arc::Arc,
    shared_lock::{SharedRwLock, ToCssWithGuard},
    stylesheets::{
        AllowImportRules, CssRuleType, Namespaces, Origin, PageSelectors, Stylesheet, UrlExtraData,
    },
};
use style_traits::{CssStringWriter, ParsingMode};

/// Parses a sheet for a cascade whose owner supplies any imported sheets.
pub fn parse_stylesheet_without_import_loader(
    lock: &SharedRwLock,
    base_url: &url::Url,
    css_text: &str,
    origin: Origin,
    quirks_mode: QuirksMode,
    media: style::media_queries::MediaList,
) -> Stylesheet {
    Stylesheet::from_str(
        css_text,
        UrlExtraData::from(base_url.clone()),
        origin,
        Arc::new(lock.wrap(media)),
        lock.clone(),
        None,
        None,
        quirks_mode,
        AllowImportRules::No,
    )
}

/// Stylo parses the entire descriptor before replacing its previous value.
pub fn set_font_face_descriptor_with_stylo(
    descriptors: &mut Descriptors,
    id: DescriptorId,
    value: &str,
) -> Option<bool> {
    with_descriptor_declaration_context(CssRuleType::FontFace, |context| {
        descriptors.set(id, context, &mut Parser::new(value)).ok()
    })
}

pub(crate) fn with_descriptor_declaration_context<R>(
    rule_type: CssRuleType,
    f: impl FnOnce(&ParserContext) -> R,
) -> R {
    crate::ensure_stylo_browser_compat_prefs();
    let url_data = UrlExtraData::from(url::Url::parse("about:blank").expect("static URL"));
    let context = ParserContext::new(
        Origin::Author,
        &url_data,
        Some(rule_type),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Cow::Owned(Namespaces::default()),
        None,
        None,
        AttrTaint::default(),
    );
    f(&context)
}

/// Serialize the top-level native rules directly, without building recursive
/// snapshots of their selectors, declarations, and child rules.
pub fn native_stylesheet_css_text_with_stylo(stylesheet: &CssNativeStylesheet) -> String {
    let guard = stylesheet.shared_lock.read();
    let mut text = CssStringWriter::new();
    for (index, rule) in stylesheet
        .contents
        .read_with(&guard)
        .rules(&guard)
        .iter()
        .enumerate()
    {
        if index != 0 {
            text.push(' ');
        }
        rule.to_css(&guard, &mut text)
            .expect("writing a rule to a string cannot fail");
    }
    text
}

/// Parse the selector list shared by CSSPageRule validation and live mutation.
pub fn parse_page_selectors_with_stylo_context(
    selector_text: &str,
    context: &ParserContext,
) -> Result<PageSelectors, CssRuleInsertError> {
    let mut input = Parser::new(selector_text);
    // CSS whitespace and comments can form an empty selector list. Unicode
    // whitespace outside CSS's whitespace set still belongs to identifiers.
    if input.is_exhausted() {
        return Ok(PageSelectors::default());
    }
    input
        .parse_entirely(|input| PageSelectors::parse(context, input))
        .map_err(|_| CssRuleInsertError::Syntax)
}

/// One native container condition exposed as a CSSOM dictionary snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssContainerConditionView {
    pub name: String,
    pub query: String,
}

pub fn container_conditions_from_native(
    conditions: &style::stylesheets::container_rule::ContainerConditions,
) -> Vec<CssContainerConditionView> {
    conditions
        .0
        .iter()
        .map(|condition| CssContainerConditionView {
            name: if condition.name().is_none() {
                String::new()
            } else {
                style_traits::ToCss::to_css_string(condition.name())
            },
            query: condition
                .query_condition()
                .map(style_traits::ToCss::to_css_string)
                .unwrap_or_default(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        native_stylesheet_css_text_with_stylo, parse_page_selectors_with_stylo_context,
        set_font_face_descriptor_with_stylo, with_descriptor_declaration_context,
    };
    use crate::{
        CssCounterStyleProperty, CssDeclarationBlock, CssNativeStylesheet, CssRuleInsertError,
        font_face_descriptor_property_names_with_stylo, page_descriptor_property_names_with_stylo,
        parse_detached_author_stylesheet_with_stylo,
    };
    use style::{
        context::QuirksMode,
        counter_style::DescriptorId,
        font_face::{DescriptorId as FontDescriptorId, Descriptors},
        moli_rule_tree as tree,
        stylesheets::{CssRule, CssRuleType},
    };
    use style_traits::{CssStringWriter, ToCss};

    fn parse_native_stylesheet(css_text: &str) -> CssNativeStylesheet {
        parse_detached_author_stylesheet_with_stylo(
            css_text,
            &url::Url::parse("about:blank").unwrap(),
            QuirksMode::NoQuirks,
        )
    }

    #[test]
    fn native_stylesheet_preserves_custom_media_terminators_and_empty_lists() {
        let sheet = parse_native_stylesheet("@custom-media --blank; @custom-media --print print;");
        assert_eq!(
            native_stylesheet_css_text_with_stylo(&sheet),
            "@custom-media --blank; @custom-media --print print;"
        );
    }

    #[test]
    fn stylo_exposes_nested_snapshots() {
        let rules = tree::parse_stylesheet_rule_views(
            "@media screen { .one { margin: 0; } @supports (display: grid) { .two { display: grid; } } }",
        );

        assert_eq!(rules.len(), 1);
        assert_eq!(
            rules[0].css_text,
            "@media screen {\n  .one { margin: 0px; }\n  @supports (display: grid) {\n  .two { display: grid; }\n}\n}"
        );
        assert_eq!(rules[0].child_rules.len(), 2);
        assert_eq!(rules[0].child_rules[0].css_text, ".one { margin: 0px; }");
        assert_eq!(
            rules[0].child_rules[0].selector_text.as_deref(),
            Some(".one")
        );
        assert_eq!(
            rules[0].child_rules[0].declaration_text.as_deref(),
            Some("margin: 0px;")
        );
        assert_eq!(rules[0].child_rules[1].child_rules.len(), 1);
        assert_eq!(
            rules[0].child_rules[1].child_rules[0].css_text,
            ".two { display: grid; }"
        );
        assert_eq!(
            rules[0].child_rules[1].child_rules[0]
                .selector_text
                .as_deref(),
            Some(".two")
        );
        assert_eq!(
            rules[0].child_rules[1].child_rules[0]
                .declaration_text
                .as_deref(),
            Some("display: grid;")
        );
    }

    #[test]
    fn nested_rule_blocks_keep_namespaces_and_declarations() {
        let namespaces = vec![String::from(
            r#"@namespace svg url("http://www.w3.org/2000/svg");"#,
        )];
        let parsed = tree::parse_nested_rule_block_views(
            &namespaces,
            "color: red; & svg|path { color: blue; } --after: 1;",
            CssRuleType::Style,
            CssRuleType::Style.bit(),
            Some(CssRuleType::Style),
            true,
        )
        .expect("nested block should parse through Stylo");

        assert_eq!(
            parsed.first_declaration_text.as_deref(),
            Some("color: red;")
        );
        assert_eq!(parsed.rules.len(), 2);
        assert_eq!(parsed.rules[0].rule_type, CssRuleType::Style);
        assert_eq!(parsed.rules[0].selector_text.as_deref(), Some("& svg|path"));
        assert_eq!(
            parsed.rules[0].declaration_text.as_deref(),
            Some("color: blue;")
        );
        assert_eq!(parsed.rules[1].rule_type, CssRuleType::NestedDeclarations);
        assert_eq!(
            parsed.rules[1].declaration_text.as_deref(),
            Some("--after: 1;")
        );
    }

    #[test]
    fn stylo_insert_rule_validation() {
        let existing = vec![
            String::from("@import url(\"a.css\");"),
            String::from("@namespace svg url(\"http://www.w3.org/2000/svg\");"),
            String::from(".one { color: red; }"),
        ];

        let inserted = tree::parse_stylesheet_rule_view_for_insert(
            &existing,
            ".two { padding: 0 1px; }",
            3,
            false,
        )
        .expect("style rule should insert");
        assert_eq!(inserted.css_text, ".two { padding: 0px 1px; }");
        assert_eq!(
            tree::parse_stylesheet_rule_view_for_insert(
                &existing,
                "@namespace html url(\"http://www.w3.org/1999/xhtml\");",
                3,
                false,
            ),
            Err(CssRuleInsertError::InvalidState)
        );
        assert_eq!(
            tree::parse_stylesheet_rule_view_for_insert(
                &[],
                "@import url(\"ignored.css\");",
                0,
                true,
            ),
            Err(CssRuleInsertError::Syntax)
        );
    }

    #[test]
    fn native_stylesheet_serializes_rules_in_source_order() {
        let stylesheet = parse_native_stylesheet(
            "@namespace svg url(\"http://www.w3.org/2000/svg\"); .one { color: red; }",
        );

        assert_eq!(
            native_stylesheet_css_text_with_stylo(&stylesheet),
            "@namespace svg url(\"http://www.w3.org/2000/svg\"); .one { color: red; }"
        );
        assert_eq!(
            tree::stylesheet_rule_tree_rule_views(&stylesheet)
                .iter()
                .map(|rule| rule.css_text.as_str())
                .collect::<Vec<_>>(),
            vec![
                "@namespace svg url(\"http://www.w3.org/2000/svg\");",
                ".one { color: red; }",
            ]
        );
    }

    #[test]
    fn native_stylesheet_exposes_keyframes_snapshot() {
        let view = tree::parse_keyframes_rule_view(
            r#"@keyframes "slide show" { from { opacity: 0; } to { opacity: 1; } }"#,
        )
        .expect("valid @keyframes should produce a CSSOM view");
        assert_eq!(view.name, "slide show");
        assert_eq!(
            view.css_text,
            "@keyframes slide\\ show {\n0% { opacity: 0; }\n100% { opacity: 1; }\n}"
        );
        assert!(
            tree::parse_keyframes_rule_view("@keyframes none { from { opacity: 0; } }").is_none(),
            "Stylo rejects invalid keyframes names"
        );
    }

    #[test]
    fn stylo_exposes_property_rules() {
        let property_rule =
            r#"@property --accent { syntax: "<color>"; inherits: false; initial-value: red; }"#;
        let rules = tree::parse_stylesheet_rule_views(property_rule);

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].rule_type, CssRuleType::Property);

        let view = tree::parse_property_rule_view(property_rule)
            .expect("valid @property should produce a CSSOM view");
        assert_eq!(view.name, "--accent");
        assert_eq!(view.syntax, "<color>");
        assert!(!view.inherits);
        assert_eq!(view.initial_value.as_deref(), Some("red"));
        assert_eq!(view.css_text, rules[0].css_text);

        assert!(
            tree::parse_property_rule_view(
                r#"@property --accent { syntax: "<color>"; inherits: false; initial-value: 10px; }"#
            )
            .is_none(),
            "Stylo rejects initial values that do not match the syntax descriptor"
        );
    }

    #[test]
    fn stylo_exposes_counter_style_rules() {
        let counter_style_rule =
            r#"@counter-style thumbs { system: cyclic; symbols: "*"; suffix: " "; }"#;
        let sheet = parse_native_stylesheet(counter_style_rule);
        assert_eq!(
            native_stylesheet_css_text_with_stylo(&sheet),
            r#"@counter-style thumbs { system: cyclic; suffix: " "; symbols: "*"; }"#
        );
        let guard = sheet.shared_lock.read();
        let [CssRule::CounterStyle(rule)] = sheet.contents.read_with(&guard).rules(&guard) else {
            panic!("expected a single @counter-style");
        };
        let rule = rule.read_with(&guard);
        assert_eq!(CssCounterStyleProperty::Name.read(rule), "thumbs");
        assert_eq!(
            CssCounterStyleProperty::Descriptor(DescriptorId::Symbols).read(rule),
            r#""*""#
        );
        let invalid =
            parse_native_stylesheet(r#"@counter-style thumbs { system: cyclic; suffix: " "; }"#);
        assert!(
            native_stylesheet_css_text_with_stylo(&invalid).is_empty(),
            "a cyclic system requires symbols"
        );
    }

    #[test]
    fn stylo_exposes_font_face_rules() {
        let font_face_rule = r#"@font-face { src: url(http://foo/bar/font.ttf); font-family: Foo; font-weight: bold; }"#;
        let rules = tree::parse_stylesheet_rule_views(font_face_rule);

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].rule_type, CssRuleType::FontFace);

        let view = tree::parse_font_face_rule_view(font_face_rule)
            .expect("valid @font-face should produce a CSSOM view");
        assert_eq!(view.css_text, rules[0].css_text);
        assert_eq!(
            view.style_text,
            r#"font-family: Foo; src: url("http://foo/bar/font.ttf"); font-weight: bold;"#
        );
        assert!(tree::parse_font_face_rule_view(".foo { color: red; }").is_none());
    }

    #[test]
    fn descriptor_property_names_are_exported_from_stylo_metadata() {
        let font_face = font_face_descriptor_property_names_with_stylo();
        assert!(font_face.contains(&"font-display"));
        assert!(font_face.contains(&"ascent-override"));
        assert!(font_face.contains(&"size-adjust"));

        let page = page_descriptor_property_names_with_stylo();
        assert!(page.contains(&"margin-top"));
        assert!(page.contains(&"page-orientation"));
        assert!(page.contains(&"marks"));
        assert!(page.contains(&"bleed"));
    }

    fn set_descriptor(name: &str, value: &str) -> Option<String> {
        let id = FontDescriptorId::from_ident(name).ok()?;
        let mut descriptors = Descriptors::default();
        set_font_face_descriptor_with_stylo(&mut descriptors, id, value)?;
        let mut css = CssStringWriter::new();
        descriptors.get(id, &mut css).ok()?;
        Some(css)
    }

    #[test]
    fn font_face_descriptor_writes_consume_one_value_and_recover_at_eof() {
        assert_eq!(
            set_descriptor("src", "local(STIXGeneral), url(/stixfonts/STIXGeneral.otf)").as_deref(),
            Some(r#"local(STIXGeneral), url("/stixfonts/STIXGeneral.otf")"#)
        );
        assert_eq!(set_descriptor("font-family", "Bar").as_deref(), Some("Bar"));
        assert_eq!(
            set_descriptor("src", "local(Bar").as_deref(),
            Some("local(Bar)")
        );
        for (name, value) in [
            ("src", r#"url("a.woff2"); font-family: injected"#),
            ("font-weight", "definitely-invalid"),
            ("font-weight", "400 !important"),
            ("font", "16px serif"),
        ] {
            assert!(set_descriptor(name, value).is_none(), "{name}: {value}");
        }
    }

    #[test]
    fn font_face_unicode_range_descriptor_accepts_comments_between_tokens() {
        for (value, expected) in [
            ("u/**/+/**/a/**/?", "U+A0-AF"),
            ("u/**/+0a/**/?", "U+A0-AF"),
            ("u/**/+0/**/?", "U+0-F"),
            ("u/**/+0/**/-0a", "U+0-A"),
            ("u/**/+0/**/-1", "U+0-1"),
            ("u/**/+/**/?", "U+0-F"),
        ] {
            let entry = set_descriptor("unicode-range", value)
                .unwrap_or_else(|| panic!("comments may occur between tokens in {value}"));

            assert_eq!(entry, expected);
        }

        let entry = set_descriptor("unicode-range", "u/**/+a/**/?, u/**/+0/**/-1")
            .expect("commented unicode ranges may occur in a list");
        assert_eq!(entry, "U+A0-AF, U+0-1");
    }

    #[test]
    fn font_face_unicode_range_comment_recovery_does_not_merge_tokens() {
        for invalid in ["u/**/0", "u/**/+a/**/b", "u/**/+0000000"] {
            assert!(
                set_descriptor("unicode-range", invalid).is_none(),
                "{invalid} must remain invalid"
            );
        }
    }

    #[test]
    fn font_face_descriptor_block_uses_stylo_descriptor_api() {
        assert_eq!(
            tree::parse_font_face_cssom_descriptor_block("src: local(Foo)").as_deref(),
            Some("src: local(Foo);")
        );
        assert_eq!(
            tree::parse_font_face_cssom_descriptor_block(
                "src: local(STIXGeneral), url(/stixfonts/STIXGeneral.otf); font-family: STIX;"
            )
            .as_deref(),
            Some(
                r#"font-family: STIX; src: local(STIXGeneral), url("/stixfonts/STIXGeneral.otf");"#
            )
        );
        assert_eq!(
            tree::parse_font_face_cssom_descriptor_block("").as_deref(),
            Some("")
        );
        assert_eq!(
            tree::parse_font_face_cssom_descriptor_block(
                "font-family: Bar !important; src: local(Bar);"
            )
            .as_deref(),
            Some("font-family: Bar !important; src: local(Bar);")
        );
        assert!(
            tree::parse_font_face_cssom_descriptor_block(
                "font-family: Bar !important extra; src: local(Bar);"
            )
            .is_none(),
            "malformed CSSOM descriptor priority must not be accepted"
        );
        assert!(
            tree::parse_font_face_cssom_descriptor_block("font: 16px serif;").is_none(),
            "ordinary declaration names must not enter the font-face descriptor block adapter"
        );
        assert!(
            tree::parse_font_face_cssom_descriptor_block(
                r#"src: url("a.woff2"); font-family: injected;"#
            )
            .is_some(),
            "valid font-face descriptor lists should parse as a block"
        );
        assert!(
            tree::parse_font_face_cssom_descriptor_block(r#"src: url("a.woff2"); color: red;"#)
                .is_none(),
            "unsupported descriptors must not be silently dropped by the block adapter"
        );
    }

    #[test]
    fn stylo_exposes_import_rule_view() {
        let view = tree::parse_import_rule_view(
            r#"@import url("support/c.css") layer(A.B) supports((display: flex) or (foo: bar)) print and (WiDtH);"#,
        )
        .expect("valid import rule should produce a Stylo view");

        assert_eq!(view.href, "support/c.css");
        assert_eq!(view.layer_name.as_deref(), Some("A.B"));
        assert_eq!(
            view.supports_text.as_deref(),
            Some("(display: flex) or (foo: bar)")
        );
        assert_eq!(view.media_text, "print and (width)");
        assert_eq!(
            view.condition_prefix,
            "layer(A.B) supports((display: flex) or (foo: bar))"
        );
        assert!(tree::parse_import_rule_view(".foo { color: red; }").is_none());
    }

    #[test]
    fn stylo_exposes_namespace_rule_view() {
        let view = tree::parse_namespace_rule_view("@namespace svg url(http://servo);")
            .expect("valid namespace rule should produce a Stylo view");

        assert_eq!(view.prefix, "svg");
        assert_eq!(view.namespace_uri, "http://servo");
        assert_eq!(view.css_text, r#"@namespace svg url("http://servo");"#);
        assert!(tree::parse_namespace_rule_view(".foo { color: red; }").is_none());
    }

    #[test]
    fn stylo_exposes_condition_rule_view() {
        let container = tree::parse_condition_rule_view("@container card (inline-size > 10px) {}")
            .expect("valid container rule should produce a Stylo view");

        assert_eq!(container.rule_type, CssRuleType::Container);
        assert_eq!(container.condition_text, "card (inline-size > 10px)");
        assert_eq!(container.container_name.as_deref(), Some("card"));
        assert_eq!(
            container.container_query.as_deref(),
            Some("(inline-size > 10px)")
        );

        let scope = tree::parse_condition_rule_view("@scope (.a) to (> .b) {}")
            .expect("valid scope rule should produce a Stylo view");
        assert_eq!(scope.rule_type, CssRuleType::Scope);
        assert_eq!(scope.scope_start.as_deref(), Some(".a"));
        assert_eq!(scope.scope_end.as_deref(), Some("> .b"));
        assert!(tree::parse_condition_rule_view("@layer a {}").is_none());
    }

    #[test]
    fn stylo_exposes_layer_rule_view() {
        let block = tree::parse_layer_rule_view("@layer A.B {}")
            .expect("valid layer block should produce a Stylo view");
        assert_eq!(block.rule_type, CssRuleType::LayerBlock);
        assert_eq!(block.name.as_deref(), Some("A.B"));
        assert!(block.names.is_empty());

        let statement = tree::parse_layer_rule_view("@layer A, B.C;")
            .expect("valid layer statement should produce a Stylo view");
        assert_eq!(statement.rule_type, CssRuleType::LayerStatement);
        assert_eq!(statement.names, vec!["A", "B.C"]);
        assert!(tree::parse_layer_rule_view("@media screen {}").is_none());
    }

    #[test]
    fn native_stylesheet_exposes_typed_rule_reads_by_path() {
        let css_text = concat!(
            r#"@import url("support/c.css") layer(A.B) print;"#,
            r#"@namespace svg url(http://servo);"#,
            r#"@counter-style thumbs { system: cyclic; symbols: "*"; suffix: " "; }"#,
            r#"@font-face { font-family: Foo; src: local(Foo); }"#,
            r#"@property --accent { syntax: "<color>"; inherits: false; initial-value: red; }"#,
            r#"@font-feature-values test_family { @annotation { the_first: 6; } }"#,
            "@keyframes slide { from { opacity: 0; } to { opacity: 1; } }",
            "@media screen {}",
            "@layer A.B {}",
        );
        let stylesheet = parse_native_stylesheet(css_text);
        let rules = tree::stylesheet_rule_tree_rule_views(&stylesheet);

        assert_eq!(rules.len(), 9);
        assert_eq!(
            tree::stylesheet_rule_tree_import_rule_view(&stylesheet, &[0]),
            tree::parse_import_rule_view(&rules[0].css_text)
        );
        assert_eq!(
            tree::stylesheet_rule_tree_namespace_rule_view(&stylesheet, &[1]),
            tree::parse_namespace_rule_view(&rules[1].css_text)
        );
        let counter_style_name = {
            let guard = stylesheet.shared_lock.read();
            let native_rules = stylesheet
                .contents
                .read_with(&guard)
                .rules
                .read_with(&guard);
            let CssRule::CounterStyle(rule) = &native_rules.0[2] else {
                panic!("expected @counter-style at index 2");
            };
            CssCounterStyleProperty::Name.read(rule.read_with(&guard))
        };
        assert_eq!(counter_style_name, "thumbs");
        assert_eq!(
            tree::stylesheet_rule_tree_font_face_rule_view(&stylesheet, &[3]),
            tree::parse_font_face_rule_view(&rules[3].css_text)
        );
        assert_eq!(
            tree::stylesheet_rule_tree_property_rule_view(&stylesheet, &[4]),
            tree::parse_property_rule_view(&rules[4].css_text)
        );
        assert_eq!(
            tree::stylesheet_rule_tree_font_feature_values_rule_view(&stylesheet, &[5]),
            tree::parse_font_feature_values_rule_view(&rules[5].css_text)
        );
        assert_eq!(rules[6].prelude_text.as_deref(), Some("slide"));
        assert_eq!(rules[7].prelude_text.as_deref(), Some("screen"));
        assert_eq!(rules[8].prelude_text.as_deref(), Some("A.B"));
    }

    #[test]
    fn stylo_exposes_font_feature_values_rules() {
        let font_feature_values_rule = "@font-feature-values test_family { @annotation { the_first: 6; } @styleset { yo: 7; di: 10 9 4 5; } }";
        let rules = tree::parse_stylesheet_rule_views(font_feature_values_rule);

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].rule_type, CssRuleType::FontFeatureValues);
        assert_eq!(
            rules[0].css_text,
            "@font-feature-values test_family {\n@annotation {\nthe_first: 6;\n}\n@styleset {\nyo: 7;\ndi: 10 9 4 5;\n}\n}"
        );

        let view = tree::parse_font_feature_values_rule_view(font_feature_values_rule)
            .expect("font-feature-values view");
        assert_eq!(view.css_text, rules[0].css_text);
        assert_eq!(view.font_family, "test_family");
        assert_eq!(view.annotation[0].name, "the_first");
        assert_eq!(view.annotation[0].values, vec![6]);
        assert_eq!(view.styleset[0].name, "yo");
        assert_eq!(view.styleset[0].values, vec![7]);
        assert_eq!(view.styleset[1].name, "di");
        assert_eq!(view.styleset[1].values, vec![10, 9, 4, 5]);
        assert!(
            tree::parse_font_feature_values_rule_view(
                "@font-feature-values serif { @annotation { the_first: 6; } }"
            )
            .is_none(),
            "Stylo rejects generic family names"
        );
    }

    #[test]
    fn stylo_exposes_page_rules() {
        let page_rule =
            r#"@page :first { margin-top: 1px; @top-left { content: "x"; color: red; } }"#;
        let rules = tree::parse_stylesheet_rule_views(page_rule);

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].rule_type, CssRuleType::Page);
        assert_eq!(
            rules[0].css_text,
            "@page :first {\n  margin-top: 1px;\n  @top-left { content: \"x\"; color: red; }\n}"
        );
        assert_eq!(rules[0].child_rules.len(), 1);
        assert_eq!(rules[0].child_rules[0].rule_type, CssRuleType::Margin);
        assert_eq!(
            rules[0].child_rules[0].css_text,
            "@top-left { content: \"x\"; color: red; }"
        );

        let view =
            tree::parse_page_rule_view(page_rule).expect("valid @page should produce a CSSOM view");
        assert_eq!(view.css_text, rules[0].css_text);
        assert_eq!(view.selector_text, ":first");
        assert_eq!(view.style_text, "margin-top: 1px;");
        assert_eq!(view.child_rules.len(), 1);
        assert_eq!(view.child_rules[0].name, "top-left");
        assert_eq!(
            view.child_rules[0].style_text,
            r#"content: "x"; color: red;"#
        );
        let stylesheet = parse_native_stylesheet(page_rule);
        assert_eq!(
            tree::stylesheet_rule_tree_margin_rule_view(&stylesheet, &[0, 0]).as_ref(),
            Some(&view.child_rules[0])
        );

        let margin_view =
            tree::parse_page_margin_rule_view(r#"@top-left { content: "x"; color: red; }"#)
                .expect("valid page margin rule should produce a CSSOM view");
        assert_eq!(margin_view, view.child_rules[0]);
        let descriptor_entries = tree::parse_page_descriptor_entries("margin", "1px 2px 3px 4px")
            .expect("page margin shorthand should parse through Stylo");
        assert_eq!(
            descriptor_entries
                .iter()
                .map(|entry| (entry.name.as_str(), entry.value.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("margin-top", "1px"),
                ("margin-right", "2px"),
                ("margin-bottom", "3px"),
                ("margin-left", "4px"),
            ]
        );
        assert!(
            tree::parse_page_descriptor_entries("margin-top", "1px; margin-bottom: 2px").is_none(),
            "page descriptor values must not inject extra declarations"
        );
        assert_eq!(
            tree::parse_page_descriptor_entries("size", "jis-b5 landscape")
                .expect("page size descriptor should parse through Stylo")
                .iter()
                .map(|entry| (entry.name.as_str(), entry.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("size", "jis-b5 landscape")]
        );
        assert_eq!(
            tree::parse_page_descriptor_entries("page-orientation", "rotate-left")
                .expect("page orientation descriptor should parse through Stylo")
                .iter()
                .map(|entry| (entry.name.as_str(), entry.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("page-orientation", "rotate-left")]
        );
        assert!(tree::parse_page_rule_view(".foo { color: red; }").is_none());
        assert!(tree::parse_page_margin_rule_view("@media screen { }").is_none());
    }

    #[test]
    fn page_and_margin_descriptor_blocks_match_stylo_rule_views() {
        let page_style = "margin: 1px 2px; size: portrait; color: red;";
        let page_block = with_descriptor_declaration_context(CssRuleType::Page, |context| {
            assert!(CssDeclarationBlock::parse("color: red;", context).is_empty());
            CssDeclarationBlock::parse(page_style, context).css_text()
        });
        let page_view = tree::parse_page_rule_view(&format!("@page {{ {page_style} }}"))
            .expect("page rule should parse through Stylo");
        assert_eq!(page_block, page_view.style_text);
        assert!(!page_block.contains("color"));

        let margin_style = r#"content: "x"; color: red; margin-top: 4px; bad-descriptor: 1;"#;
        let margin_block = tree::parse_page_margin_descriptor_block("bottom-right", margin_style)
            .expect("page margin descriptor block should parse through Stylo");
        let margin_view =
            tree::parse_page_margin_rule_view(&format!("@bottom-right {{ {margin_style} }}"))
                .expect("page margin rule should parse through Stylo");
        assert_eq!(margin_block, margin_view.style_text);
        assert_eq!(margin_view.name, "bottom-right");
        assert!(margin_block.contains("margin-top: 4px"));
        assert!(!margin_block.contains("bad-descriptor"));
        assert_eq!(
            tree::parse_page_margin_descriptor_block("top-left", "bad-descriptor: 1;").as_deref(),
            Some("")
        );
        assert!(
            tree::parse_page_margin_descriptor_block("not-a-margin", r#"content: "x";"#).is_none()
        );
    }

    #[test]
    fn stylo_exposes_nested_mutation_snapshots() {
        let existing = vec![String::from(".one { color: red; }")];
        let inserted = tree::insert_nested_rule(
            &[],
            &existing,
            "@supports (display: grid) { .two { display: grid; } }",
            1,
            CssRuleType::Media.bit(),
            None,
        )
        .expect("supports rule should insert into media rule");
        assert_eq!(inserted.rules.len(), 2);
        assert_eq!(inserted.rules[1].rule_type, CssRuleType::Supports);
        assert_eq!(
            inserted.rules[1].child_rules[0].css_text,
            ".two { display: grid; }"
        );

        let deleted = tree::delete_nested_rule(
            &[],
            &inserted
                .rules
                .iter()
                .map(|rule| rule.css_text.clone())
                .collect::<Vec<_>>(),
            0,
            CssRuleType::Media.bit(),
            None,
        )
        .expect("nested style rule should delete");
        assert_eq!(deleted.rules.len(), 1);
        assert_eq!(
            deleted.css_text,
            "@supports (display: grid) {\n  .two { display: grid; }\n}"
        );
    }

    #[test]
    fn stylo_exposes_keyframe_mutation_snapshots() {
        let existing = vec![String::from("0% { opacity: 0; }")];
        let inserted = tree::insert_keyframe_rule(
            &[],
            &existing,
            "to { opacity: 1; transform: translateX(10px); }",
            1,
        )
        .expect("keyframe rule should insert into keyframes rule");
        assert_eq!(inserted.rules.len(), 2);
        assert_eq!(inserted.rules[1].rule_type, CssRuleType::Keyframe);
        assert_eq!(
            inserted.rules[1].css_text,
            "100% { opacity: 1; transform: translateX(10px); }"
        );

        let deleted = tree::delete_keyframe_rule(
            &[],
            &inserted
                .rules
                .iter()
                .map(|rule| rule.css_text.clone())
                .collect::<Vec<_>>(),
            0,
        )
        .expect("keyframe rule should delete");
        assert_eq!(deleted.rules.len(), 1);
        assert_eq!(
            deleted.css_text,
            "100% { opacity: 1; transform: translateX(10px); }"
        );
    }

    #[test]
    fn stylo_exposes_keyframe_selector_helpers() {
        assert_eq!(
            tree::normalize_keyframe_selector_text("from"),
            Some(String::from("0%"))
        );
        assert_eq!(
            tree::normalize_keyframe_selector_text("50%, to"),
            Some(String::from("50%, 100%"))
        );
        assert_eq!(tree::normalize_keyframe_selector_text("body"), None);

        assert!(tree::keyframe_selector_texts_match("from", "0%"));
        assert!(tree::keyframe_selector_texts_match("50%, to", "50%, 100%"));
        assert!(!tree::keyframe_selector_texts_match("50%, to", "50%"));
    }

    #[test]
    fn page_selector_list_normalizes_css_whitespace_and_retains_identifier_characters() {
        let normalize = |text: &str| {
            with_descriptor_declaration_context(CssRuleType::Page, |context| {
                parse_page_selectors_with_stylo_context(text, context)
                    .ok()
                    .map(|selectors| selectors.to_css_string())
            })
        };
        for empty in ["", " \t\r\n\u{000c}", "/**/", " /*comment*/ /**/ "] {
            assert_eq!(normalize(empty), Some(String::new()));
        }
        for identifier in [
            "name\u{00a0}",
            "\u{00a0}",
            "\u{2003}:left",
            "name\\ ",
            "\\ name",
        ] {
            assert_eq!(normalize(identifier), Some(identifier.to_owned()));
        }
        assert_eq!(normalize("name\u{000b}"), None);
        assert_eq!(normalize(":RIGHT"), Some(String::from(":right")));
        assert_eq!(
            normalize(":first, named:left"),
            Some(String::from(":first, named:left"))
        );
        assert_eq!(normalize(":notapagepseudo"), None);
    }

    #[test]
    fn stylo_parse_and_serialize() {
        let rules =
            tree::parse_stylesheet_rule_texts("@import url(\"a.css\") screen; .one { margin: 0; }");

        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].css_text, "@import url(\"a.css\") screen;");
        assert_eq!(rules[1].css_text, ".one { margin: 0px; }");
    }

    #[test]
    fn constructed_stylesheet_drops_import_rules() {
        let rules = tree::parse_constructed_stylesheet_rule_views(
            "@import url(\"ignored.css\"); .target { color: blue; }",
        );

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].css_text, ".target { color: blue; }");
    }
}
