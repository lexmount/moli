//! CSSOM value projection and compatibility helpers.
//!
//! These helpers are not the owner for ordinary CSS property grammar. Property
//! validity belongs to Stylo/PDB or a narrow Stylo-backed adapter. The helpers
//! here are limited to CSSOM token serialization, legacy compatibility
//! projection, and custom-property / var() syntax checks needed before Stylo can
//! resolve substituted values.

use cssparser::{ParseError, Parser, ToCss, Token, TokenSerializationType, serialize_string};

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
    (!value.contains('\\') && !css_value_may_contain_env_function(value))
        || normalize_cssom_component_value_serialization(value).is_some()
}

/// This is a conservative token trigger, not grammar validation.
pub fn css_value_may_contain_var_function(value: &str) -> bool {
    value
        .as_bytes()
        .windows(4)
        .any(|window| matches!(window, [b'v' | b'V', b'a' | b'A', b'r' | b'R', b'(']))
}

/// This validates var() token structure before substitution, but does not decide
/// ordinary property grammar.
pub(crate) fn css_declaration_value_has_valid_var_functions(value: &str) -> bool {
    (!value.contains('\\') && !css_value_may_contain_var_function(value))
        || css_var_functions_are_valid(value)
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
    let input = value;
    let mut input = Parser::new(input);
    let mut css_text = String::new();
    serialize_component_values(
        &mut input,
        &mut css_text,
        TokenSerializationType::Nothing,
        ComponentValueSerialization::Cssom,
    )?;
    Some(css_text.trim().to_owned())
}

/// Serialize unparsed CSS, removing comments but retaining token boundaries.
pub fn serialize_unparsed_tokens(source: &str) -> String {
    serialize_token_streams(&[source], false)
}

/// Join CSSOM substitution results without allowing adjacent tokens to fuse.
pub fn join_css_token_streams(streams: &[&str]) -> String {
    serialize_token_streams(streams, true)
}

fn serialize_token_streams(streams: &[&str], preserve_comments: bool) -> String {
    let mut output = String::new();
    let mut previous = TokenSerializationType::Nothing;
    for &stream in streams {
        let mut source = stream;
        let mut pending = stream;
        // Read one raw token at a time. A component-value parser would consume
        // nested blocks and could synthesize closing tokens across fragments.
        while !source.is_empty() {
            let mut parser = Parser::new(source);
            let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
                break;
            };
            let consumed = parser.position().byte_index();
            if !matches!(token, Token::Comment(_)) {
                let next = token.serialization_type();
                if previous.needs_separator_when_before(next) {
                    output.push_str("/**/");
                }
                let end = pending.len() - source.len() + consumed;
                output.push_str(&pending[..end]);
                previous = next;
                pending = &source[consumed..];
            } else if !preserve_comments {
                pending = &source[consumed..];
            }
            source = &source[consumed..];
        }
        if preserve_comments {
            output.push_str(pending);
        }
    }
    output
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
    previous_token: TokenSerializationType,
    mode: ComponentValueSerialization,
) -> Option<()> {
    serialize_until(input, css_text, previous_token, mode, |_| false).map(drop)
}

/// Consume the separator only at this depth. Nested blocks always serialize
/// through the ordinary component path. Return true when a separator was read.
fn serialize_until<'i>(
    input: &mut Parser<'i>,
    css_text: &mut String,
    mut previous_token: TokenSerializationType,
    mode: ComponentValueSerialization,
    separator: impl Fn(&Token) -> bool,
) -> Option<bool> {
    let mut pending_whitespace = false;
    while let Ok(token) = input.next_including_whitespace_and_comments() {
        if separator(token) {
            return Some(true);
        }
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
            ComponentValueSerialization::Cssom => serialize_cssom_component_token(token, css_text)?,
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
                && let Token::Function(name) = token
                && name.eq_ignore_ascii_case("env")
            {
                let nested: Result<(), ParseError<()>> = input.parse_nested_block(|input| {
                    serialize_cssom_env_function_body(input, css_text)
                        .ok_or_else(|| cssparser::ParseError::custom::<()>(()))
                });
                nested.ok()?;
            } else {
                let nested: Result<(), ParseError<()>> = input.parse_nested_block(|input| {
                    serialize_component_values(input, css_text, previous_token, mode)
                        .ok_or_else(|| cssparser::ParseError::custom::<()>(()))
                });
                nested.ok()?;
            }
            closing_token.to_css(css_text).ok()?;
            previous_token = closing_token.serialization_type();
        }
    }
    Some(false)
}

fn cssom_parts(value: &str, separator: impl Fn(&Token) -> bool) -> Option<Vec<String>> {
    let mut input = Parser::new(value);
    let mut parts = Vec::new();
    loop {
        input.skip_whitespace();
        let mut part = String::new();
        let more = serialize_until(
            &mut input,
            &mut part,
            TokenSerializationType::Nothing,
            ComponentValueSerialization::Cssom,
            &separator,
        )?;
        parts.push(part.trim().to_owned());
        if !more {
            return Some(parts);
        }
    }
}

/// Project unparsed components. Stylo validates and expands actual shorthands.
pub fn box_shorthand_value_components(value: &str) -> Option<Vec<String>> {
    let mut parts = cssom_parts(value, |token| {
        matches!(token, Token::WhiteSpace(_) | Token::Comment(_))
    })?;
    parts.retain(|part| !part.is_empty());
    (!parts.is_empty()).then_some(parts)
}

pub fn top_level_comma_separated_component_values(value: &str) -> Option<Vec<String>> {
    let parts = cssom_parts(value, |token| matches!(token, Token::Comma))?;
    parts.iter().all(|part| !part.is_empty()).then_some(parts)
}

pub fn normalize_cssom_component_value_serialization_with_spaced_slash(
    value: &str,
) -> Option<String> {
    let parts = cssom_parts(value, |token| matches!(token, Token::Delim('/')))?;
    Some(parts.join(" / ").trim().to_owned())
}

fn serialize_cssom_env_function_body<'i>(
    input: &mut Parser<'i>,
    css_text: &mut String,
) -> Option<()> {
    let name = input.next().ok()?;
    if !matches!(name, Token::Ident(_)) {
        return None;
    }
    serialize_cssom_component_token(name, css_text)?;

    let mut pending_whitespace = false;
    while let Ok(token) = input.next_including_whitespace_and_comments() {
        match token {
            Token::WhiteSpace(_) | Token::Comment(_) => {
                pending_whitespace = true;
            }
            Token::Comma => {
                return serialize_cssom_env_fallback(input, css_text);
            }
            token if css_env_index_token_is_valid(token) => {
                if !pending_whitespace {
                    return None;
                }
                if !css_text.ends_with([' ', '(']) {
                    css_text.push(' ');
                }
                serialize_cssom_component_token(token, css_text)?;
                pending_whitespace = false;
            }
            _ => return None,
        }
    }

    Some(())
}

fn css_env_index_token_is_valid(token: &Token<'_>) -> bool {
    matches!(
        token,
        Token::Number {
            int_value: Some(integer),
            ..
        } if *integer >= 0
    )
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

fn css_var_functions_are_valid(value: &str) -> bool {
    let input = value;
    let mut input = Parser::new(input);
    validate_css_var_functions_in_component_values(&mut input).is_some()
        || recover_left_open_css_var_function(value).is_some()
}

fn recover_left_open_css_var_function(value: &str) -> Option<&str> {
    let value = trim_css_whitespace_and_comments(value);
    let recovered = value.strip_suffix(';').map(str::trim_end).unwrap_or(value);
    let body = strip_ascii_case_prefix(recovered, "var(")?;
    if body.contains(')') {
        return None;
    }
    let mut input = Parser::new(body);
    validate_css_var_function_body(&mut input)
        .is_some()
        .then_some(recovered)
}

fn strip_ascii_case_prefix<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        .then(|| &value[prefix.len()..])
}

fn validate_css_var_functions_in_component_values(input: &mut Parser<'_>) -> Option<()> {
    while let Ok(token) = input.next_including_whitespace_and_comments() {
        let validate = match token {
            Token::Function(name) if name.eq_ignore_ascii_case("var") => {
                validate_css_var_function_body
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => validate_css_var_functions_in_component_values,
            _ => continue,
        };
        let nested: Result<(), ParseError<()>> = input.parse_nested_block(|input| {
            validate(input).ok_or_else(|| cssparser::ParseError::custom::<()>(()))
        });
        nested.ok()?;
    }
    Some(())
}

fn validate_css_var_function_body(input: &mut Parser<'_>) -> Option<()> {
    let name = input.next().ok()?;
    let Token::Ident(name) = name else {
        return None;
    };
    if !name.starts_with("--") {
        return None;
    }

    while let Ok(token) = input.next_including_whitespace_and_comments() {
        match token {
            Token::WhiteSpace(_) | Token::Comment(_) => {}
            Token::Comma => return validate_css_var_functions_in_component_values(input),
            _ => return None,
        }
    }
    Some(())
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
        box_shorthand_value_components, css_declaration_value_has_valid_env_functions,
        css_declaration_value_has_valid_var_functions, normalize_css_variable_specified_value,
        normalize_cssom_component_value_serialization,
        normalize_cssom_component_value_serialization_with_spaced_slash,
        normalize_custom_property_specified_value, serialize_component_values_single_line,
        top_level_comma_separated_component_values,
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
    fn escaped_substitution_names_reach_component_validation() {
        for value in [r"\65 nv()", r"calc(2px + \65 nv(1))", r"e\6e v(, red)"] {
            assert!(
                !css_declaration_value_has_valid_env_functions(value),
                "{value}"
            );
        }
        for value in [r"\76 ar()", r"calc(2px + v\61 r(x))", r"va\72 (color, red)"] {
            assert!(
                !css_declaration_value_has_valid_var_functions(value),
                "{value}"
            );
        }
        for value in [
            r"v\61 r(--gap, 2px)",
            r"\65 nv(safe-area-inset-top)",
            r#" "\76 ar()" "#,
            r"custom\ value",
        ] {
            assert!(
                css_declaration_value_has_valid_var_functions(value),
                "{value}"
            );
            assert!(
                css_declaration_value_has_valid_env_functions(value),
                "{value}"
            );
        }
    }

    #[test]
    fn substitution_names_skip_leading_comments_but_require_an_identifier() {
        assert_eq!(
            normalize_cssom_component_value_serialization("env(/**/ viewport-segment-width 1 0)")
                .as_deref(),
            Some("env(viewport-segment-width 1 0)")
        );
        assert!(css_declaration_value_has_valid_var_functions(
            r"var(/**/ --\78 , red)"
        ));
        for invalid in ["env(/**/ 2)", "env(/**/)", "env(width+1)"] {
            assert!(
                normalize_cssom_component_value_serialization(invalid).is_none(),
                "{invalid}"
            );
        }
        for invalid in ["var(/**/)", "var(/**/ 1)", "var(/**/ bad)"] {
            assert!(
                !css_declaration_value_has_valid_var_functions(invalid),
                "{invalid}"
            );
        }
    }

    #[test]
    fn component_serialization_handles_nested_escaped_names_and_indexed_env_tokens() {
        assert_eq!(
            normalize_cssom_component_value_serialization(
                r"f([env(viewport-segment-width 1/**/0, g(\61 ))])"
            )
            .as_deref(),
            Some("f([env(viewport-segment-width 1 0, g(a))])")
        );
        for input in [
            "f([env(width 1.5, red)])",
            "f({env(width -2)})",
            "f(env(width+2))",
        ] {
            assert!(
                normalize_cssom_component_value_serialization(input).is_none(),
                "{input}"
            );
        }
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

        for invalid in [
            "env()",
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
    fn open_var_recovery_requires_a_valid_body_before_trimming_the_semicolon() {
        for (input, expected) in [
            ("VAR(--x;", Some("VAR(--x")),
            (" /*lead*/var(--x /**/ ; ", Some("var(--x /**/")),
            ("var(--x, 20px;", Some("var(--x, 20px")),
            ("var(--x);", None),
            ("var(--x 20px;", None),
            ("var(not-custom;", None),
            ("var(;", None),
        ] {
            assert_eq!(
                super::recover_left_open_css_var_function(input),
                expected,
                "{input}"
            );
        }
        assert!(css_declaration_value_has_valid_var_functions("var(--x;"));
        assert!(!css_declaration_value_has_valid_var_functions(
            "var(--x 20px;"
        ));
    }

    #[test]
    fn nested_var_validation_visits_all_component_block_kinds() {
        for (value, expected) in [
            ("f(([{VAR(--x, var(--y))}]))", true),
            ("var(--x, [f({var(invalid)})])", false),
            (r"f([v\61 r(bad)])", false),
            ("var(--a, {ok} (var(--b extra)))", false),
            ("[var(--x,)] var(--y, /**/)", true),
        ] {
            assert_eq!(
                super::css_var_functions_are_valid(value),
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn css_var_function_validator_matches_custom_property_syntax() {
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
        ] {
            assert!(
                css_declaration_value_has_valid_var_functions(valid),
                "{valid} should be accepted"
            );
        }

        for invalid in [
            "var()",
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
        assert_eq!(normalize_css_variable_specified_value("var(--x ())"), None);
        assert_eq!(
            normalize_css_variable_specified_value("red").as_deref(),
            Some("red")
        );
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
            normalize_css_variable_specified_value(r#"var(ident("--myprop"), FAIL)"#),
            None
        );
    }

    #[test]
    fn top_level_component_separators_leave_nested_tokens_intact() {
        assert_eq!(
            box_shorthand_value_components(" 1px/**/  2px /* gap */ calc(2px + 1em) ").unwrap(),
            ["1px", "2px", "calc(2px + 1em)"]
        );
        assert!(box_shorthand_value_components("/* empty */").is_none());
        assert!(top_level_comma_separated_component_values("x, /**/ ,y").is_none());
        assert_eq!(
            top_level_comma_separated_component_values(r#""x,y", [a, b], var(--x, c,d)"#).unwrap(),
            [r#""x,y""#, "[a, b]", "var(--x, c,d)"]
        );
        assert_eq!(
            normalize_cssom_component_value_serialization_with_spaced_slash("1px/var(--x, a/b)/")
                .as_deref(),
            Some("1px / var(--x, a/b) /")
        );
    }
}
