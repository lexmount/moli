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
    Object(WebApiInstance<'s>),
}

impl<'s> webidl::WebIdlConverter<'s> for Operand<'s> {
    type Options = OperandType;

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        options: &OperandType,
    ) -> Result<Self, webidl::WebIdlError> {
        let numeric = web_api_interfaces::CSSNumericValue::DESCRIPTOR;
        let keyword = web_api_interfaces::CSSKeywordValue::DESCRIPTOR;
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && let Some(instance) = match options {
                OperandType::Component => {
                    WebApiInstance::resolve_any(scope, object, &[numeric, keyword])
                }
                OperandType::Numberish | OperandType::Numeric => {
                    numeric.resolve_instance(scope, object)
                }
                OperandType::Keywordish => keyword.resolve_instance(scope, object),
            }
        {
            return Ok(Self::Object(instance));
        }
        if matches!(options, OperandType::Numeric) {
            return Err(webidl::WebIdlError::cannot_convert(
                context,
                "CSSNumericValue",
            ));
        }
        if matches!(options, OperandType::Numberish)
            || (matches!(options, OperandType::Component) && value.is_number())
        {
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

impl<'s> StyleValueFactory<'s> {
    pub(super) fn rectify(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        operand: Operand<'s>,
        kind: ComponentType,
    ) -> Option<v8::Local<'s, v8::Object>> {
        match operand {
            Operand::Number(number) => {
                // A JS fraction is a percentage even for an RGB channel.
                return match kind {
                    ComponentType::Rgb | ComponentType::Percent => {
                        self.unit(scope, number * 100., "percent")
                    }
                    ComponentType::Number => self.unit(scope, number, "number"),
                    ComponentType::Angle => self.unit(scope, number, "deg"),
                };
            }
            Operand::Keyword(keyword) if keyword.eq_ignore_ascii_case("none") => {
                return Some(values::keyword_value(scope, keyword));
            }
            Operand::Object(instance) => {
                let object = instance.target();
                let accepted = if instance
                    .implements(scope, web_api_interfaces::CSSKeywordValue::DESCRIPTOR)
                {
                    css_keyword_value(scope, object)
                        .is_some_and(|value| value.eq_ignore_ascii_case("none"))
                } else {
                    math::numeric_type(scope, object).is_some_and(|ty| match kind {
                        ComponentType::Rgb => ty.matches_number() || ty.matches_percentage(),
                        ComponentType::Percent => ty.matches_percentage(),
                        ComponentType::Number => ty.matches_number(),
                        ComponentType::Angle => ty.matches_angle(),
                    })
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
}

// Rectifying CSSKeywordish assigns a DOMString directly, without invoking
// the CSSKeywordValue constructor. Color space validity is checked on write.
pub(super) fn keyword<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operand: Operand<'s>,
) -> v8::Local<'s, v8::Object> {
    match operand {
        Operand::Keyword(keyword) => values::keyword_value(scope, keyword),
        Operand::Object(instance) => instance.target(),
        Operand::Number(_) => unreachable!("Keywordish conversion returned a number"),
    }
}
