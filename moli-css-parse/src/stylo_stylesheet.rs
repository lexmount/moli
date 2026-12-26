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
        CssCounterStyleProperty, CssDeclarationBlock, CssNativeStylesheet, ParsedCssomProperty,
        font_face_descriptor_property_names_with_stylo, page_descriptor_property_names_with_stylo,
        parse_detached_author_stylesheet_with_stylo,
    };
    use style::{
        context::QuirksMode,
        counter_style::DescriptorId,
        font_face::{DescriptorId as FontDescriptorId, Descriptors},
        moli_rule_tree::parse_font_face_cssom_style,
        stylesheets::{CssRule, CssRuleType},
    };
    use style_traits::{CssStringWriter, ToCss};

    fn parse_native_stylesheet(css_text: &str) -> CssNativeStylesheet {
        parse_detached_author_stylesheet_with_stylo(
            css_text,
            &url::Url::parse("https://styles.test/main.css").unwrap(),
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
    fn native_stylesheet_serializes_rules_in_source_order() {
        let sheet = parse_native_stylesheet(
            r#"@import url("a.css") screen; @namespace svg url("http://www.w3.org/2000/svg"); .one { margin: 0; }"#,
        );
        assert_eq!(
            native_stylesheet_css_text_with_stylo(&sheet),
            r#"@import url("a.css") screen; @namespace svg url("http://www.w3.org/2000/svg"); .one { margin: 0px; }"#
        );
    }

    #[test]
    fn native_page_rule_serializes_margin_boxes_with_its_descriptors() {
        let sheet = parse_native_stylesheet(
            r#"@page :first { margin-top: 1px; @top-left { content: "x"; color: red; } }"#,
        );
        assert_eq!(
            native_stylesheet_css_text_with_stylo(&sheet),
            "@page :first {\n  margin-top: 1px;\n  @top-left { content: \"x\"; color: red; }\n}"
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
    fn font_face_css_text_recovers_per_descriptor_and_preserves_priority() {
        with_descriptor_declaration_context(CssRuleType::FontFace, |context| {
            for (text, expected) in [
                ("src: local(Foo)", "src: local(Foo);"),
                (
                    "src: local(STIXGeneral), url(/stixfonts/STIXGeneral.otf); font-family: STIX;",
                    r#"font-family: STIX; src: local(STIXGeneral), url("/stixfonts/STIXGeneral.otf");"#,
                ),
                ("", ""),
                (
                    "font-family: Bar !important; src: local(Bar);",
                    "font-family: Bar !important; src: local(Bar);",
                ),
                (
                    "font-family: Bar !important extra; src: local(Bar);",
                    "src: local(Bar);",
                ),
                ("font: 16px serif;", ""),
                (
                    r#"src: url("a.woff2"); font-family: injected;"#,
                    r#"font-family: injected; src: url("a.woff2");"#,
                ),
                (
                    r#"src: url("a.woff2"); color: red;"#,
                    r#"src: url("a.woff2");"#,
                ),
            ] {
                let face = parse_font_face_cssom_style(context, text);
                assert_eq!(face.style_css_text(), expected, "{text}");
            }
        });
    }

    #[test]
    fn page_cssom_edits_expand_margins_and_reject_extra_declarations() {
        with_descriptor_declaration_context(CssRuleType::Page, |context| {
            let mut block = CssDeclarationBlock::parse_css_text("color: red;", context);
            assert!(block.is_empty());
            for (name, value) in [
                ("margin", "1px 2px 3px 4px"),
                ("size", "jis-b5 landscape"),
                ("page-orientation", "rotate-left"),
            ] {
                let parsed = ParsedCssomProperty::parse(name, value, false, context).unwrap();
                block.set_parsed_property(parsed);
                assert_eq!(block.property_value(name).as_deref(), Some(value));
            }
            for (side, value) in [
                ("margin-top", "1px"),
                ("margin-right", "2px"),
                ("margin-bottom", "3px"),
                ("margin-left", "4px"),
            ] {
                assert_eq!(block.property_value(side).as_deref(), Some(value));
            }
            assert!(
                ParsedCssomProperty::parse("margin-top", "1px; margin-bottom: 2px", false, context)
                    .is_none()
            );
        });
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
}
