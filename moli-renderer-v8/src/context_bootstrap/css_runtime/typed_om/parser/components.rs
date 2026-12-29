use super::*;
use cssparser::{ParseError, ParseErrorKind};
use moli_webapi::css_values;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSS.parseValue")]
struct ValueArgs {
    #[webidl(required, converter = "dom_string")]
    css: String,
}

// Keep source slices for unknown tokens and numeric precision. Split commas
// only after nested blocks and functions have been consumed as single values.
pub(super) enum Component<'i> {
    Token(Token<'i>, &'i str),
    Block(&'static str, Vec<Self>),
    Function(cssparser::CowRcStr<'i>, Vec<Self>),
}

pub(super) enum Error {
    Invalid,
    TooLarge,
}

pub(super) fn consume<'i>(
    input: &mut Parser<'i>,
    remaining: &mut usize,
) -> Result<Vec<Component<'i>>, ParseError<Error>> {
    let mut values = Vec::new();
    loop {
        let start = input.position();
        let Ok(token) = input.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        if matches!(token, Token::Comment(_)) {
            continue;
        }
        *remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| ParseError::custom(Error::TooLarge))?;
        let component = match token {
            Token::Function(name) => {
                Component::Function(name, input.parse_nested_block(|p| consume(p, remaining))?)
            }
            Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock => {
                let name = match token {
                    Token::ParenthesisBlock => "()",
                    Token::SquareBracketBlock => "[]",
                    _ => "{}",
                };
                Component::Block(name, input.parse_nested_block(|p| consume(p, remaining))?)
            }
            token if token.is_parse_error() => return Err(ParseError::custom(Error::Invalid)),
            _ => Component::Token(token, input.slice_from(start)),
        };
        values.push(component);
    }
    Ok(values)
}

impl Component<'_> {
    fn bind<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        match self {
            Self::Block(name, body) => {
                let items = list(scope, body, true);
                Block::new((*name).into(), items)
                    .bind(scope)
                    .expect("bind CSSParserBlock")
                    .into()
            }
            Self::Function(name, body) => {
                let args = groups(scope, body, true);
                Function::new(name.to_string(), args)
                    .bind(scope)
                    .expect("bind CSSParserFunction")
                    .into()
            }
            Self::Token(Token::Ident(name), _) => {
                css_values::new_keyword_value(scope, name.to_string()).into()
            }
            Self::Token(token, source) => {
                let unit = match token {
                    Token::Number { .. } => Some("number".to_owned()),
                    Token::Percentage { .. } => Some("percent".to_owned()),
                    Token::Dimension { unit, .. } => css_values::normalize_unit_name(unit)
                        .filter(|name| name != "number" && name != "percent"),
                    _ => None,
                };
                if let Some(unit) = unit
                    && let Some(value) = css_numeric_token_value(token, source)
                {
                    return css_values::new_unit_value(scope, value, &unit).into();
                }
                v8_string(scope, source).expect("CSS token").into()
            }
        }
    }
}

pub(super) fn list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[Component<'_>],
    frozen: bool,
) -> v8::Local<'s, v8::Array> {
    let values: Vec<_> = items.iter().map(|item| item.bind(scope)).collect();
    array(scope, &values, frozen)
}

fn groups<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[Component<'_>],
    frozen: bool,
) -> v8::Local<'s, v8::Array> {
    let mut values = Vec::new();
    if !items.is_empty() {
        for group in items.split(|item| matches!(item, Component::Token(Token::Comma, _))) {
            values.push(list(scope, group, frozen).into());
        }
    }
    array(scope, &values, frozen)
}

enum Output {
    One,
    List,
    CommaList,
}

fn parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    output: Output,
) {
    let Some(ValueArgs { css }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let mut input = Parser::new(&css);
    input.set_nested_block_limit(MAX_DEPTH);
    let mut remaining = MAX_NODES;
    let result = input.parse_entirely(|p| consume(p, &mut remaining));
    match result {
        Ok(items) => match output {
            Output::One => {
                let mut values = items
                    .iter()
                    .filter(|item| !matches!(item, Component::Token(Token::WhiteSpace(_), _)));
                if let (Some(item), None) = (values.next(), values.next()) {
                    rv.set(item.bind(scope));
                } else {
                    webidl::throw_dom_exception(
                        scope,
                        "SyntaxError",
                        "Expected one CSS component value",
                    );
                }
            }
            Output::List => rv.set(list(scope, &items, false).into()),
            Output::CommaList => rv.set(groups(scope, &items, false).into()),
        },
        Err(error) if matches!(error.kind, ParseErrorKind::Custom(Error::TooLarge)) => {
            crate::util::throw_range_error(scope, "CSS component list is too large")
        }
        Err(_) => webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS component value"),
    }
}

pub(in crate::context_bootstrap) fn parse_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    parse(scope, args, rv, Output::One);
}

pub(in crate::context_bootstrap) fn parse_value_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    parse(scope, args, rv, Output::List);
}

pub(in crate::context_bootstrap) fn parse_comma_value_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    parse(scope, args, rv, Output::CommaList);
}

// CSSParserToken in Chromium retains double precision but bounds the numeric
// range by f32::MAX. The source slice matters: cssparser's Token stores f32
// values and saturates its integer field at i32 boundaries.
fn css_numeric_token_value(token: &Token<'_>, source: &str) -> Option<f64> {
    let number = numeric_source(token, source)?.parse::<f64>().ok()?;
    Some(number.clamp(-f64::from(f32::MAX), f64::from(f32::MAX)))
}

fn numeric_source<'a>(token: &Token<'_>, source: &'a str) -> Option<&'a str> {
    match token {
        Token::Number { .. } => Some(source),
        Token::Percentage { .. } => source.strip_suffix('%'),
        Token::Dimension { unit, .. } => {
            let Some((prefix, _)) = source.split_once('\\') else {
                return source.strip_suffix(unit.as_ref());
            };
            // The unit can contain escapes. Re-tokenize only the unescaped
            // prefix so the CSS parser decides whether an 'e' is an exponent.
            let mut parser = cssparser::Parser::new(prefix);
            match parser.next().ok()? {
                Token::Number { .. } => Some(prefix),
                Token::Dimension { unit, .. } => prefix.strip_suffix(unit.as_ref()),
                _ => None,
            }
        }
        _ => None,
    }
}
