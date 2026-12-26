//! Parse the no-argument @function subset omitted by Stylo's rule tree.
//! Keep result tokens intact until substitution, and conditions as native
//! queries so that changes to the consuming element are observed on each read.
use std::{collections::HashMap, sync::Arc};

use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser,
};
use style::stylesheets::container_rule::ContainerConditions;

pub(crate) type CustomFunctions = HashMap<String, Arc<CustomCssFunction>>;

#[derive(Debug, Default)]
pub(crate) struct CustomCssFunction {
    pub(crate) result: Option<String>,
    pub(crate) container_results: Vec<ContainerResult>,
}

#[derive(Debug)]
pub(crate) struct ContainerResult {
    pub(crate) conditions: ContainerConditions,
    pub(crate) result: String,
}

pub(crate) fn parse_custom_functions(text: &str) -> CustomFunctions {
    let mut input = Parser::new(text);
    StyleSheetParser::new(&mut input, &mut FunctionParser)
        .flatten()
        .filter(|(_, function)| function.result.is_some() || !function.container_results.is_empty())
        .map(|(name, function)| (name, Arc::new(function)))
        .collect()
}

#[cfg(test)]
pub(crate) fn css_function_rule_text_is_insertable(text: &str) -> bool {
    cssparser::parse_one_rule(&mut Parser::new(text), &mut FunctionParser).is_ok()
}

struct FunctionParser;

impl<'i> QualifiedRuleParser<'i> for FunctionParser {
    type Prelude = ();
    type QualifiedRule = (String, CustomCssFunction);
    type Error = ();
}

impl<'i> AtRuleParser<'i> for FunctionParser {
    type Prelude = String;
    type AtRule = (String, CustomCssFunction);
    type Error = ();

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<String, ParseError<()>> {
        if !name.eq_ignore_ascii_case("function") {
            return Err(ParseError::custom(()));
        }
        let name = input.expect_function()?.clone();
        if !name.starts_with("--") || name.len() == 2 {
            return Err(ParseError::custom(()));
        }
        input.parse_nested_block(|args| Ok(args.expect_exhausted()?))?;
        Ok(name.to_string())
    }

    fn parse_block(
        &mut self,
        name: String,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<Self::AtRule, ParseError<()>> {
        let mut function = CustomCssFunction::default();
        for item in RuleBodyParser::new(
            input,
            &mut BodyParser {
                allow_container: true,
            },
        )
        .flatten()
        {
            match item {
                BodyItem::Result(value) => {
                    function.result = Some(value);
                    // A later unconditional result overrides all earlier branches.
                    function.container_results.clear();
                }
                BodyItem::Container(branch) => function.container_results.push(branch),
            }
        }
        Ok((name, function))
    }
}

struct BodyParser {
    allow_container: bool,
}

enum BodyItem {
    Result(String),
    Container(ContainerResult),
}

impl<'i> DeclarationParser<'i> for BodyParser {
    type Declaration = BodyItem;
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Result<BodyItem, ParseError<()>> {
        if !name.eq_ignore_ascii_case("result") || input.is_exhausted() {
            return Err(ParseError::custom(()));
        }
        let start = input.position();
        input.expect_no_error_token()?;
        Ok(BodyItem::Result(input.slice_from(start).trim().to_owned()))
    }
}

impl<'i> AtRuleParser<'i> for BodyParser {
    type Prelude = ContainerConditions;
    type AtRule = BodyItem;
    type Error = ();

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Self::Prelude, ParseError<()>> {
        if !self.allow_container || !name.eq_ignore_ascii_case("container") {
            return Err(ParseError::custom(()));
        }
        moli_css_parse::parse_container_prelude(input).ok_or_else(|| ParseError::custom(()))
    }

    fn parse_block(
        &mut self,
        conditions: ContainerConditions,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<BodyItem, ParseError<()>> {
        let Some(BodyItem::Result(result)) = RuleBodyParser::new(
            input,
            &mut BodyParser {
                allow_container: false,
            },
        )
        .flatten()
        .last() else {
            return Err(ParseError::custom(()));
        };
        Ok(BodyItem::Container(ContainerResult { conditions, result }))
    }
}

impl<'i> QualifiedRuleParser<'i> for BodyParser {
    type Prelude = ();
    type QualifiedRule = BodyItem;
    type Error = ();
}

impl<'i> RuleBodyItemParser<'i, BodyItem, ()> for BodyParser {
    fn parse_declarations(&self) -> bool {
        true
    }
    fn parse_qualified(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_css_function_parser_extracts_container_results() {
        let functions = parse_custom_functions(
            r#"
            @function --b() {
              @container --cont (width = 5px) { result: 5px; }
              @container --cont (width = 10px) { result: 10px; }
            }
            "#,
        );
        let function = functions.get("--b").expect("custom function");
        assert_eq!(function.container_results.len(), 2);
        let condition = &function.container_results[0].conditions.0[0];
        assert_eq!(
            style_traits::ToCss::to_css_string(condition.name()),
            "--cont"
        );
        assert!(condition.query_condition().is_some());
        assert_eq!(function.container_results[0].result, "5px");
    }

    #[test]
    fn custom_css_function_body_preserves_rule_boundaries_and_result_order() {
        let functions = parse_custom_functions(
            r#"@function --f() {
                result: fallback;
                @container --cont (width = 5px) { result: 5px; }
                @container --next (width = 10px) { result: 10px; }
            }
            @function --g() {
                @container (width: 10px) { result: 1em; }
                result: 2em;
            }"#,
        );
        let first = &functions["--f"];
        assert_eq!(first.result.as_deref(), Some("fallback"));
        assert_eq!(first.container_results.len(), 2);
        assert_eq!(first.container_results[0].result, "5px");
        assert_eq!(first.container_results[1].result, "10px");
        assert!(functions["--g"].container_results.is_empty());
        assert_eq!(functions["--g"].result.as_deref(), Some("2em"));
    }

    #[test]
    fn custom_function_parser_recovers_without_rescanning_other_rules() {
        let functions = parse_custom_functions(
            r#"
            @media all { @function --ignored() { result: no; } }
            div { content: "@function --ignored() {}"; }
            @function --ignored(42) { result: no; }
            @function --name() { result: old; }
            @FuNcTiOn --n\61 me(/**/) {
                result: "a;b";
                @container (width > 1px) {
                   result: old; @container (width > 2px) { result: ignored; }
                   result: calc(1px + 1em);
                }
                @container ??? { result: ignored; }
            }
            @function --name() { result: ; }
        "#,
        );
        assert_eq!(functions.len(), 1);
        let function = &functions["--name"];
        assert_eq!(function.result.as_deref(), Some("\"a;b\""));
        assert_eq!(function.container_results.len(), 1);
        assert_eq!(function.container_results[0].result, "calc(1px + 1em)");
    }
}
