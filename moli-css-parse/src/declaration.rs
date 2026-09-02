//! Source declarations for the CSS inspector.

use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, Delimiter, ParseError, Parser, QualifiedRuleParser,
    RuleBodyItemParser, RuleBodyParser, parse_important,
};

use crate::canonical_style_property_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CssDeclaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

/// Inspect authored declarations in source order. CDP needs duplicate and
/// unknown properties as well as the original spelling of their values.
pub fn parse_inspector_declarations(style_text: &str) -> Vec<CssDeclaration> {
    let mut input = Parser::new(style_text);
    RuleBodyParser::new(&mut input, &mut DeclarationListParser)
        .filter_map(Result::ok)
        .collect()
}

/// Recover the declaration-list serialization for a stylesheet that ended in
/// one valid, unclosed `var()` reference.
///
/// Stylo accepts the EOF-recovered rule but currently appends the missing `)`
/// to its stored value. This helper only removes that character when the raw
/// final declaration and Stylo's serialized final declaration otherwise match
/// exactly. The caller is responsible for associating the result with the
/// rightmost native style rule.
pub fn recover_stylesheet_eof_open_var_declaration_text(
    stylesheet_text: &str,
    serialized_declaration_text: &str,
) -> Option<String> {
    let serialized_declaration = parse_inspector_declarations(serialized_declaration_text)
        .into_iter()
        .last()?;

    for block_start in eof_open_curly_block_starts(stylesheet_text) {
        let Some(source_declaration) =
            parse_inspector_declarations(&stylesheet_text[block_start + 1..])
                .into_iter()
                .last()
        else {
            continue;
        };
        if !css_value_is_eof_open_var_function(&source_declaration.value)
            || source_declaration.name != serialized_declaration.name
            || source_declaration.important != serialized_declaration.important
            || serialized_declaration.value != format!("{})", source_declaration.value)
        {
            continue;
        }

        let value_start = serialized_declaration_text.rfind(&serialized_declaration.value)?;
        let closing_parenthesis = value_start + serialized_declaration.value.len() - 1;
        if serialized_declaration_text.as_bytes()[closing_parenthesis] != b')'
            || !serialized_declaration_suffix_matches(
                &serialized_declaration_text[closing_parenthesis + 1..],
                serialized_declaration.important,
            )
        {
            continue;
        }

        let mut recovered = String::with_capacity(serialized_declaration_text.len() - 1);
        recovered.push_str(&serialized_declaration_text[..closing_parenthesis]);
        recovered.push_str(&serialized_declaration_text[closing_parenthesis + 1..]);
        return Some(recovered);
    }
    None
}

fn serialized_declaration_suffix_matches(suffix: &str, important: bool) -> bool {
    let suffix = suffix.trim();
    if important {
        suffix.eq_ignore_ascii_case("!important;")
    } else {
        suffix == ";"
    }
}

fn eof_open_curly_block_starts(css_text: &str) -> Vec<usize> {
    let mut open_blocks = Vec::new();
    let input = css_text;
    let mut input = Parser::new(input);
    collect_eof_open_curly_block_starts(&mut input, &mut open_blocks);
    open_blocks
}

fn collect_eof_open_curly_block_starts<'i>(input: &mut Parser<'i>, open_blocks: &mut Vec<usize>) {
    loop {
        let token_start = input.position();
        let Ok(token) = input.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        let is_curly = matches!(token, cssparser::Token::CurlyBracketBlock);
        if !matches!(
            token,
            cssparser::Token::Function(_)
                | cssparser::Token::ParenthesisBlock
                | cssparser::Token::SquareBracketBlock
                | cssparser::Token::CurlyBracketBlock
        ) {
            continue;
        }

        let mut nested_end = None;
        let nested: Result<(), ParseError<()>> = input.parse_nested_block(|input| {
            collect_eof_open_curly_block_starts(input, open_blocks);
            nested_end = Some(input.position());
            Ok(())
        });
        if nested.is_ok() && is_curly && nested_end == Some(input.position()) {
            open_blocks.push(token_start.byte_index());
        }
    }
}

fn css_value_is_eof_open_var_function(value: &str) -> bool {
    let value = value.strip_suffix(';').unwrap_or(value).trim();
    value
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("var("))
        && !value.contains(')')
        && style::moli_declaration_block::with_detached_style_context(|context| {
            Parser::new(value)
                .parse_entirely(|input| {
                    style::custom_properties::VariableValue::parse(input, None, context.url_data)
                })
                .is_ok()
        })
}

struct DeclarationListParser;

impl<'i> DeclarationParser<'i> for DeclarationListParser {
    type Declaration = CssDeclaration;
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _declaration_start: &cssparser::ParserState,
    ) -> Result<Self::Declaration, ParseError<Self::Error>> {
        if input.is_exhausted() {
            return Err(ParseError::custom(()));
        }
        let start = input.position();
        let end = input.parse_until_before(Delimiter::Bang, |input| {
            input.expect_no_error_token()?;
            Ok::<_, ParseError<()>>(input.position())
        })?;
        let important = input.try_parse(parse_important).is_ok() && input.is_exhausted();
        let value = if important {
            input.slice(start..end)
        } else {
            // Keep an unrecognized priority in the inspector's source value.
            input.expect_no_error_token()?;
            input.slice_from(start)
        }
        .trim();
        let name = canonical_style_property_name(&name);
        if name.is_empty() || value.is_empty() {
            return Err(ParseError::custom(()));
        }
        Ok(CssDeclaration {
            name,
            value: value.to_owned(),
            important,
        })
    }
}

impl<'i> AtRuleParser<'i> for DeclarationListParser {
    type Prelude = ();
    type AtRule = CssDeclaration;
    type Error = ();
}

impl<'i> QualifiedRuleParser<'i> for DeclarationListParser {
    type Prelude = ();
    type QualifiedRule = CssDeclaration;
    type Error = ();
}

impl<'i> RuleBodyItemParser<'i, CssDeclaration, ()> for DeclarationListParser {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::parse_inspector_declarations;

    #[test]
    fn inspector_preserves_escaped_custom_properties_and_values() {
        let entries = parse_inspector_declarations(
            r#"--a\;b:value; --\\: value; --value: a\;b; content: a\;b;"#,
        );
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].name, "--a;b");
        assert_eq!(entries[0].value, "value");
        assert_eq!(entries[1].name, r#"--\"#);
        assert_eq!(entries[1].value, "value");
        assert_eq!(entries[2].name, "--value");
        assert_eq!(entries[2].value, r#"a\;b"#);
        assert_eq!(entries[3].value, r#"a\;b"#);
    }

    #[test]
    fn inspector_reads_priorities_only_at_top_level() {
        let entries = parse_inspector_declarations(
            r#"--x: a\!important; --y: f(!important); color: red ! /**/ \69 mportant; color: blue !invalid;"#,
        );
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].value, r"a\!important");
        assert!(!entries[0].important);
        assert_eq!(entries[1].value, "f(!important)");
        assert!(!entries[1].important);
        assert_eq!(entries[2].value, "red");
        assert!(entries[2].important);
        assert_eq!(entries[3].value, "blue !invalid");
        assert!(!entries[3].important);
    }

    #[test]
    fn inspector_preserves_open_var_at_eof() {
        let entries = parse_inspector_declarations("width: var(--prop");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "width");
        assert_eq!(entries[0].value, "var(--prop");
    }

    #[test]
    fn stylesheet_eof_open_var_recovery_removes_only_stylos_inserted_parenthesis() {
        let source = r#"
            .ignored::before { content: "}"; }
            /* ignored { */
            @media all { .target { color: red; width: var(--prop
        "#;
        assert_eq!(
            super::recover_stylesheet_eof_open_var_declaration_text(
                source,
                "color: red; width: var(--prop);",
            )
            .as_deref(),
            Some("color: red; width: var(--prop;")
        );
        assert_eq!(
            super::recover_stylesheet_eof_open_var_declaration_text(
                ".target { width: var(--prop)",
                "width: var(--prop);",
            ),
            None
        );
        assert_eq!(
            super::recover_stylesheet_eof_open_var_declaration_text(
                ".target { width: var(--prop",
                "width: var(--other);",
            ),
            None
        );
    }

    #[test]
    fn inspector_keeps_duplicate_and_unknown_properties_but_skips_empty_values() {
        let entries = parse_inspector_declarations(
            "CSSFloat: left; -Webkit-Box-Sizing: border-box; width: ; --empty: /**/; color: red ! IMPORTANT; color: nope;",
        );
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].name, "cssfloat");
        assert_eq!(entries[1].name, "box-sizing");
        assert_eq!(entries[2].name, "color");
        assert_eq!(entries[2].value, "red");
        assert!(entries[2].important);
        assert_eq!(entries[3].name, "color");
        assert_eq!(entries[3].value, "nope");
        assert!(!entries[3].important);
    }
}
