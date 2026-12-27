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
