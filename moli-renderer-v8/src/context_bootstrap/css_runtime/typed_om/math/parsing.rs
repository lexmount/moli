use super::graph::Unit;
use super::*;
use crate::context_bootstrap::exposed_interfaces::TemplateBuildProfile;
use cssparser::{BasicParseErrorKind, ParseError, ParseErrorKind};

mod expression;
use expression::Expression;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSNumericValue, enumerable)]
struct NumericConstructor {
    #[webapi(static_method, callback = parse_callback, length = 1)]
    parse: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSNumericValue.parse")]
struct ParseArgs {
    #[webidl(required, converter = "usv_string")]
    css_text: String,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
    profile: TemplateBuildProfile,
) {
    if name == "CSSNumericValue" && profile == TemplateBuildProfile::Window {
        NumericConstructor::initialize_template(scope, template);
    }
}

#[derive(Clone, Copy, Debug)]
enum Error {
    Syntax,
    TooLarge,
}

// Bound parser recursion and native object creation independently of how much
// eager algebraic simplification reduces the resulting expression.
const MAX_DEPTH: usize = 128;
const MAX_NODES: usize = 32_768;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    NumericValue,
    CssText,
    TypedValue,
}

struct Budget {
    remaining: usize,
    mode: ParseMode,
}

impl Budget {
    fn spend(&mut self, amount: usize) -> Result<(), Error> {
        self.remaining = self.remaining.checked_sub(amount).ok_or(Error::TooLarge)?;
        Ok(())
    }
}

fn parse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    // This is a static operation: its this value does not participate in
    // receiver validation. Convert USVString once before inspecting syntax.
    let Some(parsed) = webidl::parse_args::<ParseArgs>(scope, &args) else {
        return;
    };
    match parse_expression(&parsed.css_text, ParseMode::NumericValue) {
        Ok(expression) => {
            if let Some(value) = expression.bind(scope, ParseMode::NumericValue) {
                rv.set(value.into());
            }
        }
        Err(Error::TooLarge) => {
            crate::util::throw_range_error(scope, "CSS numeric expression is too large")
        }
        Err(Error::Syntax) => {
            webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS numeric expression")
        }
    }
}

pub(in crate::context_bootstrap::css_runtime::typed_om) fn is_calculation(source: &str) -> bool {
    let mut parser = Parser::new(source);
    matches!(parser.next(), Ok(Token::Function(name))
        if ["calc", "min", "max", "clamp"].iter().any(|function| name.eq_ignore_ascii_case(function)))
}

/// Reify a calculation already validated against the property's grammar by
/// Stylo. Reuse numeric parsing to retain source doubles and operand order;
/// functions outside that parser's syntax can still have a native projection
/// after the style engine simplifies them (for example round(3.3px, 1px)).
pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_declared<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: &str,
    native: &style::typed_om::NumericValue,
    retained_typed_value: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let mode = if retained_typed_value {
        ParseMode::TypedValue
    } else {
        ParseMode::CssText
    };
    match parse_expression(source, mode) {
        Ok(expression) => expression.bind(scope, mode),
        Err(Error::Syntax) => reification::from_native(scope, native),
        Err(Error::TooLarge) => {
            crate::util::throw_range_error(scope, "CSS numeric expression is too large");
            None
        }
    }
}

fn parse_expression(source: &str, mode: ParseMode) -> Result<Expression, Error> {
    let mut parser = Parser::new(source);
    let mut budget = Budget {
        remaining: MAX_NODES,
        mode,
    };
    parser
        .parse_entirely(|p| parse_value(p, &mut budget, 0, false))
        .map_err(|error| match error.kind {
            ParseErrorKind::Custom(error) => error,
            ParseErrorKind::Basic(BasicParseErrorKind::TooManyNestedBlocks) => Error::TooLarge,
            _ => Error::Syntax,
        })
}

fn parse_value<'i>(
    input: &mut Parser<'i>,
    budget: &mut Budget,
    depth: usize,
    in_math: bool,
) -> Result<Expression, ParseError<Error>> {
    if depth > MAX_DEPTH {
        return Err(ParseError::custom(Error::TooLarge));
    }
    budget.spend(1).map_err(ParseError::custom)?;
    input.skip_whitespace();
    let start = input.position();
    let token = input.next()?.clone();
    let unit = match &token {
        Token::Number { .. } => Some("number".to_owned()),
        Token::Percentage { .. } => Some("percent".to_owned()),
        Token::Dimension { unit, .. } => {
            let unit = values::normalize_unit_name(unit)
                .filter(|name| name != "number" && name != "percent")
                .ok_or_else(|| ParseError::custom(Error::Syntax))?;
            Some(unit)
        }
        _ => None,
    };
    if let Some(unit) = unit {
        // cssparser identifies and unescapes tokens; recover the source number
        // as f64 rather than exposing the tokenizer's f32 rounding to WebIDL.
        let value = moli_css_parse::css_numeric_token_value(&token, input.slice_from(start))
            .ok_or_else(|| ParseError::custom(Error::Syntax))?;
        let canonicalize = in_math && budget.mode != ParseMode::TypedValue;
        return Ok(Expression::unit(Unit { value, unit }, canonicalize));
    }
    match token {
        Token::ParenthesisBlock if in_math => {
            input.parse_nested_block(|p| parse_sum(p, budget, depth + 1))
        }
        Token::Ident(name) if in_math => {
            let value = match name.to_ascii_lowercase().as_str() {
                "e" => std::f64::consts::E,
                "pi" => std::f64::consts::PI,
                "infinity" => f64::INFINITY,
                "-infinity" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                _ => return Err(ParseError::custom(Error::Syntax)),
            };
            Ok(Expression::unit(
                Unit {
                    value,
                    unit: "number".into(),
                },
                false,
            ))
        }
        Token::Function(name) => {
            let name = name.to_ascii_lowercase();
            let expression = input.parse_nested_block(|p| match name.as_str() {
                "calc" => parse_sum(p, budget, depth + 1),
                "min" | "max" => {
                    let children = p.parse_comma_separated(|p| parse_sum(p, budget, depth + 1))?;
                    let kind = if name == "min" { Kind::Min } else { Kind::Max };
                    Expression::operation(kind, children, budget).map_err(ParseError::custom)
                }
                "clamp" => {
                    let lower = optional_bound(p, budget, depth + 1)?;
                    p.expect_comma()?;
                    let value = parse_sum(p, budget, depth + 1)?;
                    p.expect_comma()?;
                    let upper = optional_bound(p, budget, depth + 1)?;
                    let (kind, children) = match (lower, upper) {
                        (Some(a), Some(b)) => (Kind::Clamp, vec![a, value, b]),
                        (Some(a), None) => (Kind::Max, vec![a, value]),
                        (None, Some(b)) => (Kind::Min, vec![value, b]),
                        (None, None) => return Ok(value),
                    };
                    Expression::operation(kind, children, budget).map_err(ParseError::custom)
                }
                _ => Err(ParseError::custom(Error::Syntax)),
            })?;
            // Standalone CSSNumericValue.parse wraps a scalar calc(). CSS
            // property text reifies its equivalent CSSUnitValue.
            if name == "calc"
                && !in_math
                && budget.mode == ParseMode::NumericValue
                && expression.is_unit()
            {
                Expression::unsimplified(Kind::Sum, vec![expression]).map_err(ParseError::custom)
            } else {
                Ok(expression)
            }
        }
        _ => Err(ParseError::custom(Error::Syntax)),
    }
}

fn optional_bound<'i>(
    input: &mut Parser<'i>,
    budget: &mut Budget,
    depth: usize,
) -> Result<Option<Expression>, ParseError<Error>> {
    if input.try_parse(|p| p.expect_ident_matching("none")).is_ok() {
        Ok(None)
    } else {
        parse_sum(input, budget, depth).map(Some)
    }
}

fn parse_sum<'i>(
    input: &mut Parser<'i>,
    budget: &mut Budget,
    depth: usize,
) -> Result<Expression, ParseError<Error>> {
    let mut children = vec![parse_product(input, budget, depth)?];
    loop {
        let start = input.state();
        // Comments alone are not whitespace around a binary + or -.
        if !matches!(input.next_including_whitespace(), Ok(Token::WhiteSpace(_))) {
            input.reset(&start);
            break;
        }
        let subtract = match input.next() {
            Ok(Token::Delim('+')) => false,
            Ok(Token::Delim('-')) => true,
            _ => {
                input.reset(&start);
                break;
            }
        };
        if !matches!(input.next_including_whitespace(), Ok(Token::WhiteSpace(_))) {
            return Err(ParseError::custom(Error::Syntax));
        }
        let mut child = parse_product(input, budget, depth)?;
        if subtract {
            child = Expression::operation(Kind::Negate, vec![child], budget)
                .map_err(ParseError::custom)?;
        }
        children.push(child);
    }
    arithmetic_sequence(Kind::Sum, children, budget).map_err(ParseError::custom)
}

fn parse_product<'i>(
    input: &mut Parser<'i>,
    budget: &mut Budget,
    depth: usize,
) -> Result<Expression, ParseError<Error>> {
    let mut children = vec![parse_value(input, budget, depth, true)?];
    loop {
        let start = input.state();
        let divide = match input.next() {
            Ok(Token::Delim('*')) => false,
            Ok(Token::Delim('/')) => true,
            _ => {
                input.reset(&start);
                break;
            }
        };
        let mut child = parse_value(input, budget, depth, true)?;
        if divide {
            child = Expression::operation(Kind::Invert, vec![child], budget)
                .map_err(ParseError::custom)?;
        }
        children.push(child);
    }
    arithmetic_sequence(Kind::Product, children, budget).map_err(ParseError::custom)
}

fn arithmetic_sequence(
    kind: Kind,
    children: Vec<Expression>,
    budget: &mut Budget,
) -> Result<Expression, Error> {
    if budget.mode == ParseMode::TypedValue {
        // CSSMathSum and CSSMathProduct written through StylePropertyMap
        // retain their operands/order even when the native declaration folds
        // them for cascade. CSS text parse performs ordinary simplification.
        budget.spend(1 + children.len())?;
        Expression::collapse(kind, children)
    } else {
        Expression::operation(kind, children, budget)
    }
}
