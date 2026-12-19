use cssparser::{Parser, Token};
use style::{
    context::QuirksMode,
    font_face::{Source, SourceList},
    moli_declaration_block::author_rule_context,
    moli_font_face::{parse_font_face_source_list, supports_font_source},
    parser::Parse,
    properties::{CSSWideKeyword, shorthands::font},
    servo_arc::Arc,
    stylesheets::{CssRuleType, UrlExtraData},
    values::{
        computed::font::{FontFamilyNameSyntax, SingleFontFamily},
        specified::font::FontFamily,
    },
};

use url::Url;

use crate::{FontSelectionCapabilities, stylo_stylesheet::with_descriptor_declaration_context};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CssFontSource {
    Local(String),
    Url(Arc<Url>),
}

impl CssFontSource {
    /// Preserve local fallbacks and share the parser's resolved URLs, including
    /// large data URLs, until a source is selected for a request.
    pub fn from_source_list(sources: &SourceList, allow_url: impl Fn(&Url) -> bool) -> Vec<Self> {
        sources
            .0
            .iter()
            .filter_map(|source| match source {
                Source::Local(name) => Some(Self::Local(name.name.to_string())),
                Source::Url(source) if supports_font_source(source) => {
                    let url = source.url.url()?;
                    allow_url(url).then(|| Self::Url(url.clone()))
                }
                Source::Url(_) => None,
            })
            .collect()
    }
}

/// Parse a FontFace constructor's sources against its creation-time base.
/// An invalid URL is an unavailable fallback, not a syntax error.
pub fn parse_font_face_sources(source: &str, base_url: Option<Url>) -> Option<Vec<CssFontSource>> {
    let sources = if let Some(base_url) = base_url {
        let data = UrlExtraData::from(base_url);
        let context = author_rule_context(&data, QuirksMode::NoQuirks, CssRuleType::FontFace);
        Parser::new(source)
            .parse_entirely(|input| SourceList::parse(&context, input))
            .ok()?
    } else {
        parse_font_face_source_list(source)?
    };
    Some(CssFontSource::from_source_list(&sources, |_| true))
}

/// A decoded family name or a generic selected by the CSS parser. Quoting a
/// generic keyword makes it a named family rather than a generic fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CssFontFamily {
    Named(String),
    Generic(style::values::computed::font::GenericFontFamily),
    /// Stylo represents the CSS math generic as an identifier on Servo.
    Math,
}

/// A CSS font-family lookup key matching Blink's case-folding hash: Unicode
/// simple folding of UTF-16 code units, without normalization or locale tailoring.
/// This is separate from platform local() full-name lookup.
pub fn font_family_name_key(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    name.chars()
        .map(|character| {
            // Blink hashes each UTF-16 code unit; surrogate pairs do not fold.
            if character.len_utf16() == 2 {
                return character;
            }
            unicode_case_mapping::case_folded(character)
                .and_then(|folded| char::from_u32(folded.get()))
                .unwrap_or(character)
        })
        .collect()
}

fn font_longhands(value: &str) -> Option<font::Longhands> {
    with_descriptor_declaration_context(CssRuleType::Style, |context| {
        Parser::new(value)
            .parse_entirely(|input| font::parse_value(context, input))
            .ok()
    })
}

/// Resolve an absolute font size for consumers without a style context.
/// Relative units and percentages need font or layout information.
pub fn absolute_font_size_px(value: &str) -> Option<f32> {
    use style::values::specified::{font::FontSize, length::LengthPercentage};
    let FontSize::Length(size) = font_longhands(value)?.font_size else {
        return None;
    };
    match size {
        LengthPercentage::Length(length) => length.to_px_if_absolute(),
        LengthPercentage::Calc(calc) => calc.to_computed_pixel_length_without_context().ok(),
        LengthPercentage::Percentage(_) => None,
    }
}

fn families(family: &FontFamily) -> Vec<CssFontFamily> {
    let FontFamily::Values(values) = family else {
        return Vec::new();
    };
    values
        .iter()
        .map(|family| match family {
            SingleFontFamily::FamilyName(name)
                if name.syntax == FontFamilyNameSyntax::Identifiers
                    && str::eq_ignore_ascii_case(&name.name, "math") =>
            {
                CssFontFamily::Math
            }
            SingleFontFamily::FamilyName(name) => CssFontFamily::Named(name.name.to_string()),
            SingleFontFamily::Generic(generic) => CssFontFamily::Generic(*generic),
        })
        .collect()
}

pub(crate) fn font_load_query_contains_css_wide_keyword(query: &str) -> bool {
    let mut input = Parser::new(query);
    while let Ok(token) = input.next() {
        if let Token::Ident(value) = token
            && (CSSWideKeyword::from_ident(value).is_ok()
                || value.eq_ignore_ascii_case("revert-rule")
                || value.eq_ignore_ascii_case("default"))
        {
            return true;
        }
    }
    false
}

#[derive(Debug)]
pub enum FontLoadQuery {
    // Servo has no platform family for a system shorthand.
    System,
    Authored {
        families: Vec<CssFontFamily>,
        selection: FontSelectionCapabilities,
    },
}

pub fn parse_system_font_shorthand(css_text: &str) -> Option<String> {
    use style::values::specified::font::SystemFont;
    use style_traits::ToCss;
    Some(
        Parser::new(css_text)
            .parse_entirely(SystemFont::parse)
            .ok()?
            .to_css_string(),
    )
}

/// Parse the entire shorthand once. FontFaceSet has no cascade for variable
/// substitution and disallows reserved identifiers even inside family names.
pub fn parse_font_load_query(query: &str) -> Option<FontLoadQuery> {
    use style::values::specified::font::SystemFont;
    if Parser::new(query).parse_entirely(SystemFont::parse).is_ok() {
        return Some(FontLoadQuery::System);
    }
    if font_load_query_contains_css_wide_keyword(query) {
        return None;
    }
    let font = font_longhands(query)?;
    Some(FontLoadQuery::Authored {
        families: families(&font.font_family),
        selection: FontSelectionCapabilities::from_shorthand(&font),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        CssFontFamily, FontLoadQuery, FontSelectionCapabilities,
        font_load_query_contains_css_wide_keyword, parse_font_load_query,
    };
    use style::{
        moli_font_face::parse_font_face_source_list, values::computed::font::GenericFontFamily,
    };
    use style_traits::ToCss;

    fn authored_families(query: &str) -> Vec<CssFontFamily> {
        let Some(FontLoadQuery::Authored { families, .. }) = parse_font_load_query(query) else {
            panic!("expected an authored font query: {query}")
        };
        families
    }

    #[test]
    fn font_name_keys_follow_chromium_case_folding_without_expansion_or_normalization() {
        use super::font_family_name_key;
        for (a, b) in [
            ("Äpfel", "äpfel"),
            ("Σπίτι", "σπίτι"),
            ("ΟΣ", "ος"),
            ("K", "k"),
            ("ẞ", "ß"),
            ("µ", "Μ"),
        ] {
            assert_eq!(
                font_family_name_key(a),
                font_family_name_key(b),
                "{a} / {b}"
            );
        }
        for (a, b) in [
            ("Straße", "STRASSE"),
            ("Å", "A\u{030a}"),
            ("İ", "i"),
            ("İ", "i\u{0307}"),
            ("𐐀", "𐐨"),
        ] {
            assert_ne!(
                font_family_name_key(a),
                font_family_name_key(b),
                "{a} / {b}"
            );
        }
    }

    fn parse_sources(source: &str) -> Option<Vec<super::CssFontSource>> {
        super::parse_font_face_sources(
            source,
            Some(url::Url::parse("https://example.test/css/").unwrap()),
        )
    }

    fn font_url(path: &str) -> super::CssFontSource {
        super::CssFontSource::Url(style::servo_arc::Arc::new(
            url::Url::parse(&format!("https://example.test/css/{path}")).unwrap(),
        ))
    }

    #[test]
    fn font_sources_resolve_once_and_skip_invalid_urls_without_rejecting_the_list() {
        use super::*;
        assert_eq!(
            parse_sources(r#"url(""), url("http://["), local(First), url("fonts/A B.woff")"#),
            Some(vec![
                CssFontSource::Local("First".into()),
                font_url("fonts/A%20B.woff")
            ])
        );
        assert_eq!(parse_sources(r#"url("http://[")"#), Some(vec![]));
        assert_eq!(
            parse_font_face_sources("url(no-base), url(https://example.test/css/absolute)", None),
            Some(vec![font_url("absolute")])
        );
    }

    #[test]
    fn font_sources_preserve_local_names_and_supported_url_fallback_order() {
        use super::*;
        assert_eq!(
            parse_sources(
                "local(Missing Font), url(bad) format('unsupported'), url(good.woff2) format('woff2')"
            ),
            Some(vec![
                CssFontSource::Local("Missing Font".into()),
                font_url("good.woff2")
            ])
        );
        assert!(parse_sources("not a source").is_none());
    }

    #[test]
    fn font_sources_accept_legacy_variable_formats_and_keep_unknown_fallbacks() {
        for format in [
            "woff-variations",
            "woff2-variations",
            "truetype-variations",
            "opentype-variations",
        ] {
            assert_eq!(
                parse_sources(&format!("url(variable) format('{format}')")),
                Some(vec![font_url("variable")]),
            );
        }
        assert_eq!(
            parse_sources(
                "url(unknown) format('svg-variations'), url(empty) format(), url(fallback) format('woff2')"
            ),
            Some(vec![font_url("fallback")]),
        );
    }

    #[test]
    fn font_sources_filter_hints_using_renderer_capabilities() {
        assert_eq!(
            parse_sources(
                r#"url(legacy) format('embedded-opentype'),
                   url(svg-color) format(woff2) tech(variations, color-svg),
                   url("fonts/Variable Font.woff2") format(WOFF2) tech(variations, features-opentype),
                   url(aat.woff2) format(woff2) tech(features-aat),
                   url(fallback) format("OTF")"#
            ),
            Some(vec![
                font_url("fonts/Variable Font.woff2"),
                font_url("aat.woff2"),
                font_url("fallback"),
            ])
        );
    }

    #[test]
    fn font_shorthand_distinguishes_quoted_and_escaped_generic_keywords() {
        for keyword in ["serif", "SeRiF", r"s\65 rif"] {
            let families = authored_families(&format!("16px {keyword}"));
            assert_eq!(families, [CssFontFamily::Generic(GenericFontFamily::Serif)]);
        }
        for name in [r#""serif""#, r#""s\65 rif""#, "Named serif"] {
            let families = authored_families(&format!("16px {name}"));
            let expected = if name == "Named serif" {
                "Named serif"
            } else {
                "serif"
            };
            assert_eq!(families, [CssFontFamily::Named(expected.into())]);
        }
    }

    #[test]
    fn font_shorthand_uses_stylo_validation_and_keeps_all_families() {
        let query = r#"italic bold 10.5px/1.2 "A B", Another Face, serif"#;
        let Some(FontLoadQuery::Authored {
            families,
            selection,
        }) = parse_font_load_query(query)
        else {
            panic!("font shorthand should parse");
        };
        assert_eq!(
            families,
            [
                CssFontFamily::Named("A B".into()),
                CssFontFamily::Named("Another Face".into()),
                CssFontFamily::Generic(GenericFontFamily::Serif),
            ]
        );
        assert_eq!(super::absolute_font_size_px(query), Some(10.5));
        assert_eq!(
            selection,
            FontSelectionCapabilities::single(700., 100., 14.)
        );
        for invalid in [
            "",
            "12px",
            "not a font",
            "inherit",
            "12px serif; color:red",
            "12px serif !important",
        ] {
            assert!(parse_font_load_query(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn font_face_source_list_quotes_unquoted_urls() {
        for (source, expected) in [
            (
                "local(STIXGeneral), url(/stixfonts/STIXGeneral.otf)",
                r#"local(STIXGeneral), url("/stixfonts/STIXGeneral.otf")"#,
            ),
            (
                "url(http://foo/bar/font.ttf)",
                r#"url("http://foo/bar/font.ttf")"#,
            ),
        ] {
            assert_eq!(
                parse_font_face_source_list(source).unwrap().to_css_string(),
                expected
            );
        }
    }

    #[test]
    fn font_load_query_validates_the_complete_shorthand_without_substitution() {
        for query in [
            "",
            "inherit",
            "default",
            "12px inherit",
            "12px default",
            r#""inherit""#,
            "12px",
            "serif",
            "12px serif; color: red",
            "-1px serif",
            "var(--x) serif",
            "var(--x, 10px) serif",
            "env(size) serif",
            "12px serif !important",
            "12px serif,",
            "caption garbage",
            r#""caption""#,
        ] {
            assert!(parse_font_load_query(query).is_none(), "{query}");
        }
        for query in [
            "12px serif",
            r#"12px "inherit""#,
            r#"12px "default""#,
            r#"italic 700 16px/1.2 "A B", serif"#,
            "calc(1em + 2px) serif",
            "caption",
            "ICON",
            "menu",
            "message-box",
            "small-caption",
            "status-bar",
            r"c\61 ption",
            "caption/**/",
            "normal normal normal normal 12px serif",
        ] {
            assert!(parse_font_load_query(query).is_some(), "{query}");
        }
    }

    #[test]
    fn font_load_query_distinguishes_reserved_identifiers_from_quoted_families() {
        for keyword in [
            "inherit",
            "initial",
            "unset",
            "default",
            "revert",
            "revert-layer",
        ] {
            for query in [keyword.to_owned(), format!("medium {keyword}")] {
                assert!(font_load_query_contains_css_wide_keyword(&query), "{query}");
            }
            for query in [format!("12px \"{keyword}\""), format!("12px '{keyword}'")] {
                assert!(
                    !font_load_query_contains_css_wide_keyword(&query),
                    "{query}"
                );
            }
        }
        assert!(font_load_query_contains_css_wide_keyword(
            r"12px \64 efault"
        ));
        assert!(!font_load_query_contains_css_wide_keyword(
            r#"12px "\69 nherit""#
        ));
    }

    #[test]
    fn font_load_queries_accept_single_system_keywords_including_css_escapes() {
        for name in [
            "caption",
            "ICON",
            "menu",
            "message-box",
            "small-caption",
            "status-bar",
            r"m\65 nu",
            "/*a*/ caption /**/",
        ] {
            assert!(parse_font_load_query(name).is_some(), "{name}");
        }
        for invalid in [
            "menu trailing",
            "menu !important",
            "'menu'",
            "caption, serif",
            "system-ui",
        ] {
            assert!(parse_font_load_query(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn absolute_font_size_uses_the_shorthand_size_only() {
        for (font, px) in [
            ("24.5px serif", 24.5),
            ("bold 24px/1.5 serif", 24.0),
            ("italic 24.75PX/32px serif", 24.75),
            (r"italic/**/24p\78 /2 serif", 24.0),
            ("calc(16px + 8px) serif", 24.0),
            ("18pt/32px serif", 24.0),
        ] {
            assert_eq!(super::absolute_font_size_px(font), Some(px), "{font}");
        }
        for font in [
            "-3px serif",
            "medium serif",
            "é日",
            "1em / 32px serif",
            "50% serif",
            "calc(1em + 8px) serif",
            "24px serif; color: red",
        ] {
            assert_eq!(super::absolute_font_size_px(font), None, "{font}");
        }
    }

    #[test]
    fn font_queries_use_decoded_families_and_computed_selection() {
        for (query, weight, width, slope) in [
            (
                r"oblique .25turn bolder expanded 12px A\20 B",
                700.,
                125.,
                90.,
            ),
            ("italic lighter condensed 12px A B", 100., 75., 14.),
            ("calc(200 + 350) 12px A B", 550., 100., 0.),
        ] {
            let Some(FontLoadQuery::Authored {
                families,
                selection,
            }) = parse_font_load_query(query)
            else {
                panic!("{query}")
            };
            assert_eq!(families, [CssFontFamily::Named("A B".into())]);
            assert_eq!(
                selection,
                FontSelectionCapabilities::single(weight, width, slope)
            );
        }
        assert_eq!(
            authored_families(r"12px A, Another\20 Long Family"),
            [
                CssFontFamily::Named("A".into()),
                CssFontFamily::Named("Another Long Family".into())
            ]
        );
        assert!(parse_font_load_query("12px A revert-layer").is_none());
        assert!(matches!(
            parse_font_load_query("caption"),
            Some(FontLoadQuery::System)
        ));
    }

    #[test]
    fn font_load_query_uses_css_tokens_for_family_and_keywords() {
        assert!(font_load_query_contains_css_wide_keyword(
            r#"italic 16px inherit"#
        ));
        assert!(!font_load_query_contains_css_wide_keyword(
            r#"16px "inheritance""#
        ));
        assert_eq!(
            authored_families(r#"italic small-caps bold 16px/2 "A B", serif"#),
            [
                CssFontFamily::Named("A B".into()),
                CssFontFamily::Generic(GenericFontFamily::Serif)
            ]
        );
        assert_eq!(
            authored_families(r#"12px "Standalone Family""#),
            [CssFontFamily::Named("Standalone Family".into())]
        );
        fn named_families(query: &str) -> Option<Vec<String>> {
            let super::FontLoadQuery::Authored { families, .. } =
                super::parse_font_load_query(query)?
            else {
                return None;
            };
            Some(
                families
                    .into_iter()
                    .filter_map(|family| match family {
                        super::CssFontFamily::Named(name) => Some(name),
                        super::CssFontFamily::Generic(_) | super::CssFontFamily::Math => None,
                    })
                    .collect(),
            )
        }
        assert_eq!(
            named_families(
                r#"italic bold 16px/2 "A, B", Literal\ Family, "Literal\"Quote", serif"#
            ),
            Some(vec![
                "A, B".to_owned(),
                "Literal Family".to_owned(),
                "Literal\"Quote".to_owned(),
            ])
        );
        assert_eq!(
            named_families(r#"16px "sans-serif", sans-serif"#),
            Some(vec!["sans-serif".to_owned()])
        );
        assert_eq!(
            named_families(r#"16px "a\0 b""#),
            Some(vec!["a\u{fffd}b".to_owned()])
        );
        assert_eq!(
            named_families(r#"16px MaTh, \6d ath, "math""#),
            Some(vec!["math".to_owned()])
        );
        assert_eq!(named_families("caption"), None);
    }
}
