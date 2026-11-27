use super::*;
use moli_webapi::css_values::css_keyword_value;

#[derive(Clone, Copy)]
pub(super) enum ComponentType {
    Rgb,
    Percent,
    Number,
    Angle,
}

#[derive(Clone, Copy, Default)]
pub(super) enum OperandType {
    #[default]
    Component,
    Numberish,
    Numeric,
    Keywordish,
}

pub(super) enum Operand<'s> {
    Number(f64),
    Keyword(String),
    Object(v8::Local<'s, v8::Object>),
}

impl<'s> webidl::WebIdlConverter<'s> for Operand<'s> {
    type Options = OperandType;

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        options: &OperandType,
    ) -> Result<Self, webidl::WebIdlError> {
        let accepts_keyword = matches!(options, OperandType::Component | OperandType::Keywordish);
        let accepts_numeric = !matches!(options, OperandType::Keywordish);
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && ((accepts_numeric
                && web_api_interfaces::CSSNumericValue::is_instance(scope, object))
                || (accepts_keyword
                    && web_api_interfaces::CSSKeywordValue::is_instance(scope, object)))
        {
            return Ok(Self::Object(object));
        }
        if matches!(options, OperandType::Numeric) {
            return Err(webidl::WebIdlError::cannot_convert(
                context,
                "CSSNumericValue",
            ));
        }
        if matches!(options, OperandType::Numberish) || (accepts_numeric && value.is_number()) {
            return webidl::convert::<webidl::Double>(scope, value, context)
                .map(|number| Self::Number(number.0));
        }
        webidl::convert::<webidl::DomString>(scope, value, context)
            .map(|keyword| Self::Keyword(keyword.0))
    }
}

pub(super) fn convert<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    kind: OperandType,
    context: webidl::Context,
) -> Option<Operand<'s>> {
    match webidl::convert_with_options::<Operand>(scope, value, context, &kind) {
        Ok(operand) => Some(operand),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

pub(super) fn rectify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operand: Operand<'s>,
    kind: ComponentType,
) -> Option<v8::Local<'s, v8::Object>> {
    match operand {
        Operand::Number(number) => {
            let (number, unit) = match kind {
                ComponentType::Rgb | ComponentType::Percent => (number * 100.0, "percent"),
                ComponentType::Number => (number, "number"),
                ComponentType::Angle => (number, "deg"),
            };
            return Some(values::unit_value(scope, number, unit.into()));
        }
        Operand::Keyword(keyword) if keyword.eq_ignore_ascii_case("none") => {
            return Some(values::keyword_value(scope, keyword));
        }
        Operand::Object(object) => {
            let accepted = if web_api_interfaces::CSSKeywordValue::is_instance(scope, object) {
                css_keyword_value(scope, object)
                    .is_some_and(|value| value.eq_ignore_ascii_case("none"))
            } else {
                match kind {
                    ComponentType::Rgb => {
                        math::matches_dimension(scope, object, "number", false)
                            || math::matches_dimension(scope, object, "percent", false)
                    }
                    ComponentType::Percent => {
                        math::matches_dimension(scope, object, "percent", false)
                    }
                    ComponentType::Number => {
                        math::matches_dimension(scope, object, "number", false)
                    }
                    ComponentType::Angle => math::matches_dimension(scope, object, "deg", false),
                }
            };
            if accepted {
                return Some(object);
            }
        }
        _ => {}
    }
    if matches!(kind, ComponentType::Angle) {
        throw_type_error(scope, "CSS color hue must be an angle or none");
    } else {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS color component");
    }
    None
}

pub(super) fn keyword<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operand: Operand<'s>,
) -> v8::Local<'s, v8::Object> {
    match operand {
        Operand::Keyword(keyword) => values::keyword_value(scope, keyword),
        Operand::Object(object) => object,
        Operand::Number(_) => unreachable!("Keywordish conversion returned a number"),
    }
}
