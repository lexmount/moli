use style::{
    context::QuirksMode,
    moli_declaration_block::{ParsedCssomProperty, style_context, with_detached_style_context},
    stylesheets::UrlExtraData,
};

/// Parse a nonempty CSSOM setter value without a document base URL.
pub fn parse_cssom_property_without_document(
    name: &str,
    value: &str,
    important: bool,
) -> Option<ParsedCssomProperty> {
    if value.is_empty() {
        return None;
    }
    with_detached_style_context(|context| {
        ParsedCssomProperty::parse(name, value, important, context)
    })
}

/// Parse a CSSStyleValue in its source URL context, retaining precise units.
pub fn parse_typed_property(
    name: &str,
    value: &str,
    url_data: Option<&UrlExtraData>,
) -> Option<ParsedCssomProperty> {
    let parse = |context: &style::parser::ParserContext<'_>| {
        ParsedCssomProperty::parse_typed(name, value, context)
    };
    match url_data {
        Some(url) => parse(&style_context(url, QuirksMode::NoQuirks)),
        None => with_detached_style_context(parse),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cssom_and_typed_om_parse_one_value_with_native_token_boundaries() {
        for (value, valid) in [
            ("", false),
            ("a;b", false),
            ("red; color: blue", false),
            ("red !important", false),
            ("red ! /**/ important", false),
            (r"red !\69 mportant", false),
            (r"a\;b", true),
            (r"hello\!important", true),
            ("[a;b]", true),
            ("{a;b}", true),
            ("a/* ; */b", true),
            (r#""a;b !important""#, true),
            (r#"url("data:image/svg+xml;a=b")"#, true),
        ] {
            assert_eq!(
                parse_cssom_property_without_document("--token", value, false).is_some(),
                valid,
                "CSSOM {value:?}"
            );
            assert_eq!(
                parse_typed_property("--token", value, None).is_some(),
                valid,
                "Typed OM {value:?}"
            );
        }
    }

    #[test]
    fn substitution_validation_visits_nested_blocks_and_escaped_names() {
        for value in [
            "var(--x)",
            "var(--x,)",
            "var(--x, )",
            "var(--x, 20px)",
            "var(--x",
            "calc(var(--x))",
            "var(--x, var(--y, var(--z, auto)))",
            "var(--x) var(--y)",
            r"v\61 r(--gap, 2px)",
            r"var(/**/ --\78 , red)",
            r#" "\76 ar()" "#,
            r#"var(ident("--myprop" calc(3 * sign(1em - 1px))), FAIL)"#,
            "f(([{VAR(--x, var(--y))}]))",
            "[var(--x,)] var(--y, /**/)",
            r"\65 nv(safe-area-inset-top)",
            "env(safe-area-inset-top,)",
            "env(safe-area-inset-top, )",
            "env(/**/ viewport-segment-width 1 0)",
            r"f([env(viewport-segment-width 1/**/0, g(\61 ))])",
            "calc(env(test, env(another, blue)))",
        ] {
            assert!(
                parse_typed_property("--token", value, None).is_some(),
                "{value}"
            );
        }
        for value in [
            "var()",
            "var(prop)",
            "var(-prop)",
            "var(20px)",
            "var(var(--prop))",
            "var(--x ())",
            "var(--x(),)",
            "var(--x (),)",
            "var(--x 20px)",
            "var(--x 20px;",
            "var(--x, var(-prop))",
            "var(--x, [f({var(invalid)})])",
            "var(--a, {ok} (var(--b extra)))",
            "var(/**/)",
            "var(/**/ 1)",
            "var(/**/ bad)",
            r"\76 ar()",
            r"calc(2px + v\61 r(x))",
            r"va\72 (color, red)",
            r"f([v\61 r(bad)])",
            r"\65 nv()",
            r"calc(2px + \65 nv(1))",
            r"e\6e v(, red)",
            "env(/**/ 2)",
            "env(/**/)",
            "env(test ())",
            "env(test(),)",
            "env(test1 test2, green)",
            "env(test1 10 20 test2, green)",
            "f([env(width 1.5, red)])",
            "f({env(width -2)})",
            "f(env(width+2))",
        ] {
            assert!(
                parse_typed_property("--token", value, None).is_none(),
                "{value}"
            );
        }
    }
}
