use super::*;
use crate::native_bridge::element::StyleMapValue;
use crate::native_value::StyleSnapshot;
use crate::web_api_interfaces;
use moli_webapi::css_values::UnitValueSlots;
use moli_webapi_declare::WebApiInstance;
use std::borrow::Cow;
use style::moli_declaration_block::SpecifiedInput;
use style::servo_arc::Arc;
use style::typed_om::TypedValue;
use style_traits::ToCss;

pub(super) use moli_webapi::css_values::{
    css_unit_value_number, css_unit_value_unit, new_keyword_value as keyword_value,
    new_unit_value as unit_value, normalize_unit_name,
};

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: StyleMapValue,
    property: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    StyleValueFactory::default().bind(scope, item, property)
}

/// Reuse handles within one conversion in one realm. The returned objects
/// remain independently mutable, even for identical adjacent values.
#[derive(Default)]
pub(super) struct StyleValueFactory<'s> {
    binding: Option<(v8::Local<'s, v8::ObjectTemplate>, UnitValueSlots<'s>)>,
    last_unit: Option<(Cow<'static, str>, v8::Local<'s, v8::String>)>,
}

impl<'s> StyleValueFactory<'s> {
    pub(super) fn unit(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        unit: impl AsRef<str> + Into<Cow<'static, str>>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.bind_unit(scope, value, unit, Into::into)
    }

    // Expressions borrow their names from a graph. Copy only on a cache miss.
    pub(super) fn borrowed_unit(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        unit: &str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.bind_unit(scope, value, unit, |name| Cow::Owned(name.into()))
    }

    fn bind_unit<N: AsRef<str>>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        name: N,
        retain: impl FnOnce(N) -> Cow<'static, str>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (template, slots) = match self.binding {
            Some(binding) => binding,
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
        let string = match &self.last_unit {
            Some((cached, string)) if cached.as_ref() == name.as_ref() => *string,
            _ => {
                let unit = retain(name);
                let string = match &unit {
                    Cow::Borrowed(name) => crate::util::v8str(scope, name),
                    Cow::Owned(name) => crate::util::v8_string(scope, name)?,
                };
                self.last_unit = Some((unit, string));
                string
            }
        };
        Some(slots.initialize(scope, object, value, string))
    }

    pub(super) fn bind(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        item: StyleMapValue,
        property: &str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let value = match item {
            StyleMapValue::Specified(SpecifiedInput::Math(nodes)) => {
                return self.expression(scope, &nodes, true);
            }
            StyleMapValue::Specified(SpecifiedInput::Transform(ops)) => {
                return transforms::from_specified(scope, &ops, self);
            }
            StyleMapValue::Specified(SpecifiedInput::Unit(unit)) => {
                let calc = unit.is_calculation();
                let object = self.unit(scope, unit.value, unit.unit)?;
                return if calc {
                    math::unit_calculation(scope, object)
                } else {
                    Some(object)
                };
            }
            StyleMapValue::SpecifiedCalculation(value) => {
                return self.numeric(scope, value, true);
            }
            StyleMapValue::Typed(value) => value,
            StyleMapValue::Opaque(value) => {
                return StyleSnapshot::Opaque {
                    property: property.into(),
                    value: Arc::new(value),
                }
                .bind(scope);
            }
        };
        // Exhaustive so a new Stylo representation must choose a Web API binding.
        Some(match value {
            TypedValue::Keyword(keyword) => keyword_value(scope, keyword.0),
            TypedValue::Numeric(value) => self.numeric(scope, value, false)?,
            TypedValue::Unparsed(segments) => unparsed::from_native(scope, segments),
            TypedValue::Transform(value) => transforms::from_native(scope, &value, self)?,
            TypedValue::Image(image) => StyleSnapshot::Image(Arc::new(image)).bind(scope)?,
        })
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable)]
struct CssStyleValuePrototypeDeclaration {
    #[webapi(method = "toString", resolved_callback = css_style_value_to_string_callback, length = 0)]
    to_string: (),
}

pub(super) fn install_typed_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "CSSStyleValue" {
        let prototype = template.prototype_template(scope);
        CssStyleValuePrototypeDeclaration::initialize_prototype_template(scope, prototype);
    } else {
        moli_webapi::css_values::install_typed_value_template_bindings(
            scope,
            template,
            interface_name,
        );
    }
}

fn css_style_value_to_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(text) = serialize(scope, instance)
        && let Some(text) = v8_string(scope, &text)
    {
        rv.set(text.into());
    }
}

pub(super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<String> {
    if let Some(text) = StyleSnapshot::with(scope, instance, |snapshot| match snapshot {
        StyleSnapshot::Opaque { value, .. } => value.css_text(),
        StyleSnapshot::Image(image) => Some(image.to_css_string()),
    }) {
        return text;
    }
    let object = instance.target();
    if instance.implements(scope, web_api_interfaces::CSSMathValue::DESCRIPTOR) {
        return math::serialize(scope, object);
    }
    if instance.implements(scope, web_api_interfaces::CSSUnparsedValue::DESCRIPTOR) {
        return unparsed::serialize(scope, object);
    }
    if instance.implements(scope, web_api_interfaces::CSSColorValue::DESCRIPTOR) {
        return super::colors::serialize(scope, instance);
    }
    if instance.implements(scope, web_api_interfaces::CSSTransformValue::DESCRIPTOR) {
        return transforms::serialize(scope, object);
    }
    moli_webapi::css_values::serialize_style_value(scope, object)
}
