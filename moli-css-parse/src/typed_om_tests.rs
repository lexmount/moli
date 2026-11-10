//! Verify that CSSOM parsing and native Typed OM projection agree.
use std::ops::ControlFlow;
use style::typed_om::{TypedValue};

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
