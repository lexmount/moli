use super::*;
use crate::context_bootstrap::IntrinsicInterface;
use crate::native_bridge::element::StyleMapValue;
use crate::native_value::StyleSnapshot;
use crate::web_api_interfaces;
use moli_webapi::css_values::UnitValueSlots;
use moli_webapi_declare::{WebApiInstance, WebApiObjectTemplate};
use std::rc::Rc;
use style::moli_declaration_block::SpecifiedInput;
use style::servo_arc::Arc;
use style::typed_om::{TypedValue, sum_value::canonical_unit};
use style_traits::ToCss;

pub(super) use moli_webapi::css_values::{
    css_unit_value_number, css_unit_value_unit, new_keyword_value as keyword_value,
    new_unit_value as unit_value, normalize_unit_name,
};

pub(super) type StyleValueHandles<'s> = smallvec::SmallVec<[v8::Local<'s, v8::Value>; 4]>;

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: StyleMapValue,
    property: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    StyleValueFactory::default().bind(scope, item, property)
}

// Templates and their interface identity belong to the isolate. Each
// conversion still checks that its own realm has installed the interface.
struct UnitTemplate {
    interface: IntrinsicInterface,
    objects: WebApiObjectTemplate,
}

impl UnitTemplate {
    fn current(scope: &mut v8::PinScope<'_, '_>) -> Option<Rc<Self>> {
        let template = match scope.get_slot::<Rc<Self>>() {
            Some(template) => template.clone(),
            None => {
                let descriptor = web_api_interfaces::CSSUnitValue::DESCRIPTOR;
                let (object, interface) =
                    IntrinsicInterface::template(scope, descriptor.name()).ok()?;
                let template = Rc::new(Self {
                    interface,
                    objects: WebApiObjectTemplate::new(v8::Global::new(scope, object), descriptor),
                });
                scope.set_slot(template.clone());
                template
            }
        };
        template.interface.ensure_ready(scope).ok()?;
        Some(template)
    }
}

/// Reuse handles within one conversion in one realm. The returned objects
/// remain independently mutable, even for identical adjacent values.
#[derive(Default)]
pub(super) struct StyleValueFactory<'s> {
    binding: Option<(Rc<UnitTemplate>, UnitValueSlots<'s>)>,
}

impl<'s> StyleValueFactory<'s> {
    pub(super) fn unit(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        unit: &'static str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let name = crate::util::v8str(scope, unit);
        self.bind_unit(scope, value, name)
    }

    pub(super) fn borrowed_unit(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        unit: &str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let name = crate::util::v8_string(scope, unit)?;
        self.bind_unit(scope, value, name)
    }

    fn bind_unit(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: f64,
        name: v8::Local<'s, v8::String>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (template, slots) = match &self.binding {
            Some(binding) => binding,
            None => self
                .binding
                .insert((UnitTemplate::current(scope)?, UnitValueSlots::new(scope))),
        };
        let object = template.objects.new_instance(scope).ok()?;
        Some(slots.write(scope, object, value, name))
    }

    pub(super) fn bind(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        item: StyleMapValue,
        property: &str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let value = match item {
            StyleMapValue::Specified(SpecifiedInput::Keyword(value)) => {
                return Some(keyword_value(scope, value));
            }
            StyleMapValue::TransformComponent(value) => {
                return transforms::from_native_component(scope, &value, self);
            }
            StyleMapValue::Specified(SpecifiedInput::Math(nodes)) => {
                // Keep declared angles in their original units until computation.
                return self.expression_with_units(scope, &nodes, true, |unit| {
                    let (name, ratio) = canonical_unit(&unit.unit);
                    if name == "deg" {
                        (unit.value, &unit.unit)
                    } else {
                        (unit.value * ratio, name)
                    }
                });
            }
            StyleMapValue::Specified(SpecifiedInput::Transform(ops)) => {
                return transforms::from_specified(scope, &ops, self);
            }
            StyleMapValue::Specified(SpecifiedInput::Unit(unit)) => {
                let calc = unit.is_calculation();
                let object = self.borrowed_unit(scope, unit.value, &unit.unit)?;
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
            TypedValue::Unparsed(segments) => unparsed::from_native(scope, segments, true),
            TypedValue::Transform(value) => transforms::from_native(scope, &value, self)?,
            TypedValue::Image(image) => StyleSnapshot::Image(Arc::new(image)).bind(scope)?,
        })
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable, signature)]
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
