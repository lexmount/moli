use super::*;
use moli_webapi::css_values::{UnitValueSlots, css_keyword_value};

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
        let accepts_keyword = matches!(options, OperandType::Component | OperandType::Keywordish);
        let accepts_numeric = !matches!(options, OperandType::Keywordish);
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && let Some(instance) = WebApiInstance::from_object(scope, object)
            && ((accepts_numeric
                && instance.implements(scope, web_api_interfaces::CSSNumericValue::DESCRIPTOR))
                || (accepts_keyword
                    && instance.implements(scope, web_api_interfaces::CSSKeywordValue::DESCRIPTOR)))
        {
            return Ok(Self::Object(instance));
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

/// A single parse or Web IDL conversion can bind several components. Resolve
/// the realm template only if a numeric wrapper is needed, and keep every
/// mutable wrapper distinct.
#[derive(Default)]
pub(super) struct Components<'s> {
    binding: Option<(v8::Local<'s, v8::ObjectTemplate>, UnitValueSlots<'s>)>,
    // Adjacent channels often share the same internalized unit string.
    last_unit: Option<(&'static str, v8::Local<'s, v8::String>)>,
}

impl<'s> Components<'s> {
    pub(super) fn unit(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        unit: &'static str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (template, slots) = match self.binding {
            Some(template) => template,
            None => *self.binding.insert((
                crate::context_bootstrap::exposed_interfaces::intrinsic_instance_template(
                    scope,
                    web_api_interfaces::CSSUnitValue::DESCRIPTOR.name(),
                )
                .ok()?,
                UnitValueSlots::new(scope),
            )),
        };
        let object = template.new_instance(scope)?;
        let unit = match self.last_unit {
            Some((name, string)) if name == unit => string,
            _ => {
                self.last_unit
                    .insert((unit, crate::util::v8str(scope, unit)))
                    .1
            }
        };
        Some(slots.initialize(scope, object, value, unit))
    }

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
