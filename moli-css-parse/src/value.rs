//! CSSOM value projection and compatibility helpers.
//!
//! These helpers are not the owner for ordinary CSS property grammar. Property
//! validity belongs to Stylo/PDB or a narrow Stylo-backed adapter. The helpers
//! here are limited to CSSOM token serialization, legacy compatibility
//! projection, and custom-property / var() syntax checks needed before Stylo can
//! resolve substituted values.

use std::sync::LazyLock;

use cssparser::{
    Delimiter, ParseError, Parser, ToCss, Token, TokenSerializationType, serialize_string,
};
use style::{custom_properties::VariableValue, stylesheets::UrlExtraData};

/// This is a conservative token trigger, not grammar validation.
pub fn css_value_may_contain_env_function(value: &str) -> bool {
    value
        .as_bytes()
        .windows(4)
        .any(|window| matches!(window, [b'e' | b'E', b'n' | b'N', b'v' | b'V', b'(']))
}

/// Ordinary property grammar still belongs to Stylo/PDB; this only prevents
/// malformed env() token trees from entering fallback storage.
pub fn css_declaration_value_has_valid_env_functions(value: &str) -> bool {
    if css_value_may_contain_env_function(value) || value.contains('\\') {
        return stylo_accepts_declaration_tokens(value);
    }
    true
}

/// This is a conservative token trigger, not grammar validation.
pub fn css_value_may_contain_var_function(value: &str) -> bool {
    value
        .as_bytes()
        .windows(4)
        .any(|window| matches!(window, [b'v' | b'V', b'a' | b'A', b'r' | b'R', b'(']))
}

/// Whether `value` is a valid standalone `var()` reference whose final
/// parenthesis was omitted at the end of a CSS input fragment.
///
/// CSSOM preserves that omission in the specified value even though Stylo's
/// declaration storage currently appends the missing parenthesis internally.
pub fn css_value_is_eof_open_var_function(value: &str) -> bool {
    recover_left_open_css_var_function(value).is_some()
}

/// This validates var() token structure before substitution, but does not decide
/// ordinary property grammar.
pub(crate) fn css_declaration_value_has_valid_var_functions(value: &str) -> bool {
    !css_value_may_contain_var_function(value)
        || stylo_accepts_declaration_tokens(value)
        || recover_left_open_css_var_function(value).is_some()
}

fn stylo_accepts_declaration_tokens(value: &str) -> bool {
    static URL_DATA: LazyLock<UrlExtraData> =
        LazyLock::new(|| UrlExtraData::from(url::Url::parse("about:blank").unwrap()));

    Parser::new(value)
        .parse_entirely(|input| VariableValue::parse(input, None, &URL_DATA))
        .is_ok()
}

/// Custom property syntax is token-stream based; this trims only CSSOM edge
/// whitespace/comments and validates var() token shape.
pub fn normalize_css_variable_specified_value(value: &str) -> Option<String> {
    let trimmed = trim_css_whitespace_and_comments(value);
    if trimmed.is_empty() {
        return Some(" ".to_owned());
    }
    let normalized = recover_left_open_css_var_function(trimmed).unwrap_or(trimmed);
    if !css_declaration_value_has_valid_var_functions(normalized) {
        return None;
    }
    Some(normalized.to_owned())
}

/// Custom properties preserve token text; this helper intentionally does not
/// interpret ordinary property grammar.
pub fn normalize_custom_property_specified_value(value: &str) -> Option<String> {
    let trimmed = trim_css_whitespace_and_comments(value);
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let normalized = recover_left_open_css_var_function(trimmed).unwrap_or(trimmed);
    Some(normalized.to_owned())
}

/// This preserves component value structure and validates nested env() syntax.
/// It is a serializer, not a property grammar parser.
pub fn normalize_cssom_component_value_serialization(value: &str) -> Option<String> {
    if !css_declaration_value_has_valid_env_functions(value) {
        return None;
    }
    let mut input = Parser::new(value);
    let mut css_text = String::new();
    serialize_component_values(
        &mut input,
        &mut css_text,
        TokenSerializationType::Nothing,
        ComponentValueSerialization::Cssom,
    )?;
    Some(css_text.trim().to_owned())
}

/// Token-serialize component values onto one line without deciding validity.
pub fn serialize_component_values_single_line(value: &str) -> Option<String> {
    let input = value;
    let mut input = Parser::new(input);
    let mut css_text = String::new();
    serialize_component_values(
        &mut input,
        &mut css_text,
        TokenSerializationType::Nothing,
        ComponentValueSerialization::PreserveTokens,
    )?;
    Some(css_text.trim().to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ComponentValueSerialization {
    Cssom,
    PreserveTokens,
}

fn serialize_component_values<'i>(
    input: &mut Parser<'i>,
    css_text: &mut String,
    mut previous_token: TokenSerializationType,
    mode: ComponentValueSerialization,
) -> Option<TokenSerializationType> {
    let mut pending_whitespace = false;
    while let Ok(token) = input.next_including_whitespace_and_comments().cloned() {
        if matches!(token, Token::WhiteSpace(_) | Token::Comment(_)) {
            pending_whitespace = true;
            continue;
        }

        let token_type = token.serialization_type();
        if pending_whitespace {
            if !css_text.ends_with([' ', '{', '(', '[']) {
                css_text.push(' ');
            }
        } else if previous_token.needs_separator_when_before(token_type) {
            css_text.push_str("/**/");
        }
        pending_whitespace = false;
        previous_token = token_type;
        match mode {
            ComponentValueSerialization::Cssom => {
                serialize_cssom_component_token(&token, css_text)?
            }
            ComponentValueSerialization::PreserveTokens => token.to_css(css_text).ok()?,
        }
        let closing_token = match token {
            Token::Function(_) | Token::ParenthesisBlock => Some(Token::CloseParenthesis),
            Token::SquareBracketBlock => Some(Token::CloseSquareBracket),
            Token::CurlyBracketBlock => Some(Token::CloseCurlyBracket),
            _ => None,
        };
        if let Some(closing_token) = closing_token {
            if mode == ComponentValueSerialization::Cssom
                && let Token::Function(name) = &token
                && name.eq_ignore_ascii_case("env")
            {
                let nested: Result<(), ParseError<()>> = input.parse_nested_block(|input| {
                    serialize_cssom_env_function_body(input, css_text)
                        .ok_or_else(|| cssparser::ParseError::custom::<()>(()))
                });
                nested.ok()?;
            } else {
                let nested: Result<TokenSerializationType, ParseError<()>> = input
                    .parse_nested_block(|input| {
                        serialize_component_values(input, css_text, previous_token, mode)
                            .ok_or_else(|| cssparser::ParseError::custom::<()>(()))
                    });
                nested.ok()?;
            }
            closing_token.to_css(css_text).ok()?;
            previous_token = closing_token.serialization_type();
        }
    }
    Some(previous_token)
}

fn serialize_cssom_env_function_body<'i>(
    input: &mut Parser<'i>,
    css_text: &mut String,
) -> Option<()> {
    input
        .parse_until_before(Delimiter::Comma, |input| {
            serialize_component_values(
                input,
                css_text,
                TokenSerializationType::Function,
                ComponentValueSerialization::Cssom,
            )
            .ok_or_else(|| ParseError::<()>::custom(()))
        })
        .ok()?;
    if input.try_parse(|input| input.expect_comma()).is_ok() {
        serialize_cssom_env_fallback(input, css_text)?;
    }
    Some(())
}

fn serialize_cssom_env_fallback<'i>(input: &mut Parser<'i>, css_text: &mut String) -> Option<()> {
    let fallback_start = input.position();
    let mut fallback = String::new();
    serialize_component_values(
        input,
        &mut fallback,
        TokenSerializationType::Nothing,
        ComponentValueSerialization::Cssom,
    )?;
    let fallback = fallback.trim();

    css_text.push(',');
    if fallback.is_empty() {
        if css_slice_contains_whitespace_or_comment(input.slice_from(fallback_start)) {
            css_text.push(' ');
        }
    } else {
        css_text.push(' ');
        css_text.push_str(fallback);
    }
    Some(())
}

fn recover_left_open_css_var_function(value: &str) -> Option<&str> {
    let value = trim_css_whitespace_and_comments(value);
    let recovered = value.strip_suffix(';').map(str::trim_end).unwrap_or(value);
    let body = strip_ascii_case_prefix(recovered, "var(")?;
    if body.contains(')') {
        return None;
    }
    stylo_accepts_declaration_tokens(recovered).then_some(recovered)
}

fn strip_ascii_case_prefix<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        .then(|| &value[prefix.len()..])
}

fn css_slice_contains_whitespace_or_comment(value: &str) -> bool {
    value.contains("/*") || value.chars().any(char::is_whitespace)
}

fn trim_css_whitespace_and_comments(value: &str) -> &str {
    let mut value = value;
    loop {
        let trimmed = value.trim_start();
        let Some(rest) = trimmed.strip_prefix("/*") else {
            value = trimmed;
            break;
        };
        let Some(comment_end) = rest.find("*/") else {
            return "";
        };
        value = &rest[comment_end + 2..];
    }

    loop {
        let trimmed = value.trim_end();
        if !trimmed.ends_with("*/") {
            return trimmed;
        }
        let Some(comment_start) = trimmed.rfind("/*") else {
            return trimmed;
        };
        value = &trimmed[..comment_start];
    }
}

fn serialize_cssom_component_token(token: &Token<'_>, css_text: &mut String) -> Option<()> {
    match token {
        Token::UnquotedUrl(value) => {
            css_text.push_str("url(");
            serialize_string(value, css_text).ok()?;
            css_text.push(')');
        }
        Token::Number { value, .. } if is_css_negative_zero(*value) => css_text.push('0'),
        Token::Percentage { unit_value, .. } if is_css_negative_zero(*unit_value) => {
            css_text.push_str("0%");
        }
        Token::Dimension { value, unit, .. } if is_css_negative_zero(*value) => {
            css_text.push('0');
            cssparser::serialize_identifier(unit, css_text).ok()?;
        }
        _ => token.to_css(css_text).ok()?,
    }
    Some(())
}

fn is_css_negative_zero(value: f32) -> bool {
    value == 0.0 && value.is_sign_negative()
}

#[cfg(test)]
mod tests {
    use super::{
        css_declaration_value_has_valid_env_functions,
        css_declaration_value_has_valid_var_functions, normalize_css_variable_specified_value,
        normalize_cssom_component_value_serialization, normalize_custom_property_specified_value,
        serialize_component_values_single_line,
    };

    #[test]
    fn cssom_component_value_serializer_normalizes_urls_and_numbers() {
        assert_eq!(
            normalize_cssom_component_value_serialization("url(http://localhost/)").as_deref(),
            Some(r#"url("http://localhost/")"#)
        );
        assert_eq!(
            normalize_cssom_component_value_serialization("5% .5% -.5% .1em -0px").as_deref(),
            Some("5% 0.5% -0.5% 0.1em 0px")
        );
    }

    #[test]
    fn cssom_component_value_serializer_validates_env_function_syntax() {
        assert_eq!(
            normalize_cssom_component_value_serialization("env(safe-area-inset-top)").as_deref(),
            Some("env(safe-area-inset-top)")
        );
        assert_eq!(
            normalize_cssom_component_value_serialization("env(safe-area-inset-top,)").as_deref(),
            Some("env(safe-area-inset-top,)")
        );
        assert_eq!(
            normalize_cssom_component_value_serialization("env(safe-area-inset-top, )").as_deref(),
            Some("env(safe-area-inset-top, )")
        );
        assert_eq!(
            normalize_cssom_component_value_serialization("env( test 0 1 , green)").as_deref(),
            Some("env(test 0 1, green)")
        );
        assert_eq!(
            normalize_cssom_component_value_serialization("calc(env(test, env(another, blue)))")
                .as_deref(),
            Some("calc(env(test, env(another, blue)))")
        );
        assert_eq!(
            normalize_cssom_component_value_serialization("env({var(--env-name)}, {10px})")
                .as_deref(),
            Some("env({var(--env-name)}, {10px})")
        );

        for valid in [
            "env(safe-area-inset-top ())",
            "env(safe-area-inset-top () )",
            "env(safe-area-inset-top() )",
            "env(safe-area-inset-top (),)",
            "env(safe-area-inset-top(),)",
            "env(test1 test2, green)",
            "env(test1 10 20 test2, green)",
            "env(test 0.1, green)",
            "env(test -1, green)",
            "env(test+0, green)",
        ] {
            assert!(normalize_cssom_component_value_serialization(valid).is_some());
            assert!(css_declaration_value_has_valid_env_functions(valid));
        }

        for invalid in [
            "env()",
            "env({}, green)",
            "env(test {0})",
            "env({test} 0)",
            "env(test, {green}, red)",
            r"\65 nv()",
        ] {
            assert_eq!(normalize_cssom_component_value_serialization(invalid), None);
            assert!(!css_declaration_value_has_valid_env_functions(invalid));
        }
    }

    #[test]
    fn component_values_single_line_serialization_removes_newlines() {
        assert_eq!(
            serialize_component_values_single_line(
                "src: local(\"foo\");\nfont-family: foo;\nfont-weight: bold;"
            ),
            Some(String::from(
                "src: local(\"foo\"); font-family: foo; font-weight: bold;"
            ))
        );
        assert_eq!(
            serialize_component_values_single_line("body {\n color: red;\n }"),
            Some(String::from("body {color: red;}"))
        );
    }

    #[test]
    fn css_var_function_validator_matches_substitution_argument_syntax() {
        for valid in [
            "var(--x)",
            "var(--x,)",
            "var(--x, )",
            "var(--x, 20px)",
            "calc(var(--x))",
            "var(--prop1, var(--prop2))",
            "var(--prop1, var(--prop2, var(--prop3, auto)))",
            "var(--prop1) var(--prop2)",
            "var(--prop",
            "var(prop)",
            "var(-prop)",
            "var(20px)",
            "var(var(--prop))",
            "var(--x ())",
            "var(--x () )",
            "var(--x() )",
            "var(--x (),)",
            "var(--x(),)",
            "var(--prop 20px)",
            "var(--prop, var(prop))",
            "var(--prop, var(-prop))",
            "var({--x}, {20px})",
        ] {
            assert!(
                css_declaration_value_has_valid_var_functions(valid),
                "{valid} should be accepted"
            );
        }

        for invalid in [
            "var()",
            "var({})",
            "var(--x {--y})",
            "var({--x} --y)",
            "var(--x, {20px} 30px)",
            "var(--x, var())",
        ] {
            assert!(
                !css_declaration_value_has_valid_var_functions(invalid),
                "{invalid} should be rejected"
            );
        }
    }

    #[test]
    fn css_var_specified_value_normalizer_trims_only_edge_comments() {
        assert_eq!(
            normalize_css_variable_specified_value("").as_deref(),
            Some(" ")
        );
        assert_eq!(
            normalize_css_variable_specified_value("  /* dropped */  ").as_deref(),
            Some(" ")
        );
        assert_eq!(
            normalize_css_variable_specified_value(
                " /* dropped */ var(--prop)  /* kept */ var(--prop) /* dropped */ "
            )
            .as_deref(),
            Some("var(--prop)  /* kept */ var(--prop)")
        );
        assert_eq!(
            normalize_css_variable_specified_value("var(--x;").as_deref(),
            Some("var(--x")
        );
        assert_eq!(normalize_css_variable_specified_value("var()"), None);
        assert_eq!(
            normalize_css_variable_specified_value("red").as_deref(),
            Some("red")
        );
    }

    #[test]
    fn eof_open_var_function_detection_is_narrow() {
        assert!(super::css_value_is_eof_open_var_function("var(--x"));
        assert!(super::css_value_is_eof_open_var_function("VAR(--x;"));
        assert!(!super::css_value_is_eof_open_var_function("var(--x)"));
        assert!(!super::css_value_is_eof_open_var_function("1px var(--x"));
        assert!(!super::css_value_is_eof_open_var_function("var({}"));
    }

    #[test]
    fn custom_property_specified_value_normalizer_preserves_ident_var_names() {
        assert_eq!(
            normalize_custom_property_specified_value("").as_deref(),
            Some("")
        );
        assert_eq!(
            normalize_custom_property_specified_value("  /* dropped */  ").as_deref(),
            Some("")
        );
        assert_eq!(
            normalize_custom_property_specified_value(
                r#" var(ident("--myprop" calc(3 * sign(1em - 1px))), FAIL) "#
            )
            .as_deref(),
            Some(r#"var(ident("--myprop" calc(3 * sign(1em - 1px))), FAIL)"#)
        );
        assert_eq!(
            normalize_css_variable_specified_value(r#"var(ident("--myprop"), FAIL)"#).as_deref(),
            Some(r#"var(ident("--myprop"), FAIL)"#)
        );
    }
}
