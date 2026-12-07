use style::{
    context::QuirksMode,
    moli_declaration_block::{ParsedCssomProperty, style_context, with_detached_style_context},
    stylesheets::UrlExtraData,
};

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
                with_detached_style_context(|context| {
                    ParsedCssomProperty::parse("--token", value, false, context)
                        .is_some_and(|parsed| !parsed.is_removal())
                }),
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
        // A nonempty argument can become a valid name after substitution.
        // Preserve the token stream here, including names that will fail later.
        for value in [
            "var(prop)",
            "var(-prop)",
            "var(20px)",
            "var(var(--prop))",
            "var(--x ())",
            "var(--x(),)",
            "var(--x (),)",
            "var(--x 20px)",
            "var(--x, var(-prop))",
            "var(--x, [f({var(invalid)})])",
            "var(/**/ 1)",
            "var(/**/ bad)",
            r"calc(2px + v\61 r(x))",
            r"va\72 (color, red)",
            r"f([v\61 r(bad)])",
            r"calc(2px + \65 nv(1))",
            "env(/**/ 2)",
            "env(test ())",
            "env(test(),)",
            "env(test1 test2, green)",
            "env(test1 10 20 test2, green)",
            "f([env(width 1.5, red)])",
            "f({env(width -2)})",
            "f(env(width+2))",
        ] {
            let parsed =
                parse_typed_property("--token", value, None).unwrap_or_else(|| panic!("{value}"));
            assert!(parsed.value().is_some(), "{value}");
            assert!(
                parse_typed_property("top", value, None)
                    .is_some_and(|parsed| parsed.has_unresolved_value()),
                "{value}"
            );
        }
        for value in [
            "var(--a, {ok} (var(--b extra)))",
            "var({--x} extra)",
            "env({name} extra)",
            r"e\6e v(, red)",
            "var()",
            "var(--x 20px;",
            "var(/**/)",
            r"\76 ar()",
            r"\65 nv()",
            "env(/**/)",
        ] {
            assert!(
                parse_typed_property("--token", value, None).is_none(),
                "{value}"
            );
        }
    }
}
