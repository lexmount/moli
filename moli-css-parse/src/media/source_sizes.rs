//! HTML source sizes need CSS component boundaries and media conditions, but
//! must validate math before CSS property clamping or app-unit conversion.

use cssparser::{Delimiter, Parser, SourcePosition, Token};
use style::{
    device::Device,
    dom::AttributeTracker,
    parser::ParserContext,
    queries::{FeatureType, QueryCondition},
    stylesheets::CustomMediaEvaluator,
    values::{
        computed::{Context, ToComputedValue},
        generics::calc::CalcUnits,
        specified::{
            Length, NoCalcLength,
            calc::{CalcNode, CalcNodeParseInPlaceOperations, CalcParseFlags, Leaf},
            length::LengthUnit,
        },
    },
};

pub(super) struct SourceSize {
    condition: Option<QueryCondition>,
    length: SourceLength,
}

enum SourceLength {
    Simple(Length),
    Math(CalcNode),
}

impl super::ParsedSourceSizes {
    pub fn evaluate(&self, device: &Device) -> f64 {
        Context::for_media_query_evaluation(device, device.quirks_mode(), |context| {
            self.list
                .iter()
                .find_map(|size| size.evaluate(context))
                .unwrap_or_else(|| {
                    f64::from(
                        Length::new(NoCalcLength::new(LengthUnit::Vw, 100.0))
                            .to_computed_value(context)
                            .px(),
                    )
                })
        })
    }
}

impl SourceSize {
    fn evaluate(&self, context: &Context) -> Option<f64> {
        if let Some(condition) = &self.condition
            && !condition
                .matches(
                    context,
                    &mut CustomMediaEvaluator::none(),
                    &mut AttributeTracker::new_dummy(),
                )
                .to_bool(false)
        {
            return None;
        }
        let value = match &self.length {
            SourceLength::Simple(length) => length.to_computed_value(context).px(),
            SourceLength::Math(expr) => {
                let mut node = expr.to_computed_value(Some(context), None);
                node.simplify_and_sort();
                let Leaf::Length(length) = node.resolve().ok()? else {
                    return None;
                };
                length.unitless_value()
            }
        };
        value.is_finite().then_some(f64::from(value.max(0.0)))
    }
}

pub(super) fn parse(parser: &mut Parser<'_>, context: &ParserContext) -> Vec<SourceSize> {
    let mut sizes = Vec::new();
    loop {
        if let Ok(size) = parser.parse_until_before(Delimiter::Comma, |component| {
            source_size(component, context).ok_or_else(|| cssparser::ParseError::<()>::custom(()))
        }) {
            sizes.push(size);
        }
        if parser.expect_comma().is_err() {
            return sizes;
        }
    }
}

fn source_size(input: &mut Parser<'_>, parser_context: &ParserContext) -> Option<SourceSize> {
    let start = input.position();
    let mut last = None;
    while !input.is_exhausted() {
        let position = input.position();
        let token = input.next().ok()?.clone();
        if matches!(
            token,
            Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock
        ) {
            input
                .parse_nested_block::<_, _, ()>(|block| {
                    block.expect_no_error_token().map_err(Into::into)
                })
                .ok()?;
        } else if token.is_parse_error() {
            return None;
        }
        last = Some((position, input.position()));
    }
    let (value_start, value_end) = last?;
    let mut value = Parser::new(input.slice(value_start..value_end));
    let length = if value
        .try_parse(|input| input.expect_function().map(|_| ()))
        .is_ok()
    {
        SourceLength::Math(parse_math(
            input.slice(value_start..value_end),
            parser_context,
        )?)
    } else {
        SourceLength::Simple(
            value
                .parse_entirely(|input| Length::parse_non_negative(parser_context, input))
                .ok()?,
        )
    };
    let normalized = normalize_zero_math(input.slice(start..value_start), parser_context)?;
    let mut condition_parser = Parser::new(&normalized);
    let condition = if condition_parser.is_exhausted() {
        None
    } else {
        Some(
            condition_parser
                .parse_entirely(|input| {
                    QueryCondition::parse(parser_context, input, FeatureType::Media)
                })
                .ok()?,
        )
    };
    Some(SourceSize { condition, length })
}

fn parse_math(raw: &str, parser_context: &ParserContext) -> Option<CalcNode> {
    let mut parser = Parser::new(raw);
    let Token::Function(name) = parser.next().ok()?.clone() else {
        return None;
    };
    let function = CalcNode::math_function(parser_context, &name).ok()?;
    let node = CalcNode::parse(
        parser_context,
        &mut parser,
        function,
        // Keep division and multiplication until after unit conversion, so
        // CSS property conversion cannot hide a non-finite math result.
        CalcParseFlags {
            in_place_operations: CalcNodeParseInPlaceOperations::No,
            ..CalcParseFlags::new(CalcUnits::LENGTH)
        },
    )
    .ok()?;
    parser.expect_exhausted().ok()?;
    Some(node)
}

// Media length features accept unitless zero, including a number-valued math
// result. Resolve only those functions to the equivalent zero token before
// handing the condition to Stylo; preserve unknown terms and nonzero numbers.
fn normalize_zero_math(raw: &str, parser_context: &ParserContext) -> Option<String> {
    let mut parser = Parser::new(raw);
    let mut copied = parser.position();
    let mut replacements = Vec::new();
    zero_math_ranges(&mut parser, parser_context, &mut replacements)?;
    let mut result = String::new();
    for (start, end) in replacements {
        result.push_str(parser.slice(copied..start));
        result.push_str(" 0 ");
        copied = end;
    }
    result.push_str(parser.slice_from(copied));
    Some(result)
}

fn zero_math_ranges<'i>(
    input: &mut Parser<'i>,
    parser_context: &ParserContext,
    replacements: &mut Vec<(SourcePosition, SourcePosition)>,
) -> Option<()> {
    while !input.is_exhausted() {
        let start = input.position();
        match input.next().ok()?.clone() {
            Token::Function(_) => {
                input
                    .parse_nested_block::<_, _, ()>(|block| {
                        block.expect_no_error_token().map_err(Into::into)
                    })
                    .ok()?;
                let end = input.position();
                if let Some(Leaf::Number(number)) =
                    parse_math(input.slice(start..end), parser_context)
                        .and_then(|node| node.resolve().ok())
                    && number.value() == 0.0
                {
                    replacements.push((start, end));
                }
            }
            Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock => {
                input
                    .parse_nested_block::<_, _, ()>(|block| {
                        zero_math_ranges(block, parser_context, replacements)
                            .ok_or_else(|| cssparser::ParseError::<()>::custom(()))
                    })
                    .ok()?;
            }
            token if token.is_parse_error() => return None,
            _ => {}
        }
    }
    Some(())
}
