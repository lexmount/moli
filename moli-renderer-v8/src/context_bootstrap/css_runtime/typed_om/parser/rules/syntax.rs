//! Parse through CSS Syntax's rule and declaration entry points. A list
//! recovers at the next rule/declaration, a single item reports a syntax error.
use super::super::components::{Component, Error, consume};
use super::*;
use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, ParseError, ParseErrorKind, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser,
};

pub(super) enum Rule<'i> {
    Declaration(CowRcStr<'i>, Vec<Component<'i>>),
    At(CowRcStr<'i>, Vec<Component<'i>>, Option<Vec<Self>>),
    Qualified(Vec<Component<'i>>, Vec<Self>),
}

struct Rules<'a> {
    options: &'a Options,
    declarations: bool,
    remaining: usize,
}

type Result<T> = std::result::Result<T, ParseError<Error>>;

fn collect<'i>(
    items: impl Iterator<
        Item = std::result::Result<
            Rule<'i>,
            (ParseError<Error>, &'i str, cssparser::SourceLocation),
        >,
    >,
) -> Result<Vec<Rule<'i>>> {
    let mut rules = Vec::new();
    for item in items {
        match item {
            Ok(rule) => rules.push(rule),
            Err((error, _, _)) if matches!(error.kind, ParseErrorKind::Custom(Error::TooLarge)) => {
                return Err(error);
            }
            Err(_) => {}
        }
    }
    Ok(rules)
}

pub(super) fn parse<'i>(css: &'i str, mode: Mode, options: &Options) -> Result<Vec<Rule<'i>>> {
    let mut input = Parser::new(css);
    input.set_nested_block_limit(MAX_DEPTH);
    let mut parser = Rules {
        options,
        declarations: matches!(mode, Mode::Declarations),
        remaining: MAX_NODES,
    };
    match mode {
        Mode::Declaration => cssparser::parse_one_declaration(&mut input, &mut parser)
            .map(|rule| vec![rule])
            .map_err(|e| e.0),
        Mode::Rule => cssparser::parse_one_rule(&mut input, &mut parser).map(|rule| vec![rule]),
        Mode::Stylesheet => collect(StyleSheetParser::new(&mut input, &mut parser)),
        Mode::Rules | Mode::Declarations => collect(RuleBodyParser::new(&mut input, &mut parser)),
    }
}

impl Rules<'_> {
    fn components<'i>(&mut self, input: &mut Parser<'i>) -> Result<Vec<Component<'i>>> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| ParseError::custom(Error::TooLarge))?;
        consume(input, &mut self.remaining)
    }

    fn body<'i>(&mut self, input: &mut Parser<'i>, declarations: bool) -> Result<Vec<Rule<'i>>> {
        let old = std::mem::replace(&mut self.declarations, declarations);
        let result = collect(RuleBodyParser::new(input, self));
        self.declarations = old;
        result
    }
}

impl<'i> RuleBodyItemParser<'i, Rule<'i>, Error> for Rules<'_> {
    fn parse_declarations(&self) -> bool {
        self.declarations
    }
    fn parse_qualified(&self) -> bool {
        !self.declarations
    }
}

impl<'i> DeclarationParser<'i> for Rules<'_> {
    type Declaration = Rule<'i>;
    type Error = Error;

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Result<Rule<'i>> {
        input.skip_whitespace();
        let mut body = self.components(input)?;
        if body
            .iter()
            .any(|c| matches!(c, Component::Token(Token::Semicolon, _)))
        {
            return Err(ParseError::custom(Error::Invalid));
        }
        while matches!(body.last(), Some(Component::Token(Token::WhiteSpace(_), _))) {
            body.pop();
        }
        Ok(Rule::Declaration(name, body))
    }
}

impl<'i> AtRuleParser<'i> for Rules<'_> {
    type Prelude = (CowRcStr<'i>, Vec<Component<'i>>);
    type AtRule = Rule<'i>;
    type Error = Error;

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Self::Prelude> {
        Ok((name, self.components(input)?))
    }
    fn rule_without_block(
        &mut self,
        (name, prelude): Self::Prelude,
        _: &ParserState,
    ) -> std::result::Result<Rule<'i>, ()> {
        Ok(Rule::At(name, prelude, None))
    }
    fn parse_block(
        &mut self,
        (name, prelude): Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<Rule<'i>> {
        let key = name.to_ascii_lowercase();
        let default_declarations = matches!(
            key.as_str(),
            "font-face"
                | "page"
                | "property"
                | "counter-style"
                | "font-palette-values"
                | "position-try"
                | "view-transition"
        );
        let declarations = self
            .options
            .get(&key)
            .copied()
            .unwrap_or(default_declarations);
        Ok(Rule::At(
            name,
            prelude,
            Some(self.body(input, declarations)?),
        ))
    }
}

impl<'i> QualifiedRuleParser<'i> for Rules<'_> {
    type Prelude = Vec<Component<'i>>;
    type QualifiedRule = Rule<'i>;
    type Error = Error;

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<Self::Prelude> {
        self.components(input)
    }
    fn parse_block(
        &mut self,
        prelude: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<Rule<'i>> {
        Ok(Rule::Qualified(prelude, self.body(input, true)?))
    }
}
