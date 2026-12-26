use super::*;
use crate::native_bridge::element::StyleMapValue;
use crate::native_value_slot::NativeValueSlot;
use crate::web_api_interfaces;
use style::moli_declaration_block::{OpaqueValue, SpecifiedInput};
use style::servo_arc::Arc;
use style::typed_om::{ImageValue, NumericValue, TypedValue};
use style_traits::ToCss;

pub(super) use moli_webapi::css_values::{
    css_unit_value_number, css_unit_value_unit, new_keyword_value as keyword_value,
    new_unit_value as unit_value, normalize_unit_name,
};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSImageValue)]
struct CssImageValueObjectDeclaration {}

pub(super) const IMAGE: NativeValueSlot<Arc<ImageValue>> =
    NativeValueSlot::new("__moliCssImageValue");

pub(super) const OPAQUE: NativeValueSlot<(style::Atom, Arc<OpaqueValue>)> =
    NativeValueSlot::new("__moliOpaqueStyleValue");

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: StyleMapValue,
    property: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let value = match item {
        StyleMapValue::Specified(SpecifiedInput::Math(nodes)) => {
            return math::from_expression(scope, &nodes, true);
        }
        StyleMapValue::Specified(SpecifiedInput::Transform(ops)) => {
            return transforms::from_specified(scope, &ops);
        }
        StyleMapValue::Specified(SpecifiedInput::Unit(unit)) => {
            let calc = unit.is_calculation();
            let object = unit_value(scope, unit.value, unit.unit);
            return if calc {
                math::unit_calculation(scope, object)
            } else {
                Some(object)
            };
        }
        StyleMapValue::SpecifiedCalculation(value) => return math::from_calculation(scope, &value),
        StyleMapValue::Typed(value) => value,
        StyleMapValue::Opaque(value) => {
            let object = moli_webapi::css_values::new_style_value(scope);
            OPAQUE.set(scope, object, (property.into(), Arc::new(value)));
            return Some(object);
        }
    };
    // Exhaustive so a new Stylo representation must choose a Web API binding.
    Some(match value {
        TypedValue::Keyword(keyword) => keyword_value(scope, keyword.0),
        TypedValue::Numeric(NumericValue::Unit(unit)) => unit_value(
            scope,
            f64::from(unit.value),
            unit.css_unit_name().to_owned(),
        ),
        TypedValue::Numeric(value) => math::from_native(scope, &value)?,
        TypedValue::Unparsed(segments) => unparsed::from_native(scope, segments),
        TypedValue::Transform(value) => transforms::from_native(scope, &value)?,
        TypedValue::Image(image) => {
            let object = CssImageValueObjectDeclaration::new().bind(scope).ok()?;
            IMAGE.set(scope, object, Arc::new(image));
            object
        }
    })
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable)]
struct CssStyleValuePrototypeDeclaration {
    #[webapi(method = "toString", callback = css_style_value_to_string_callback, length = 0)]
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
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(text) = serialize(scope, args.this())
        && let Some(text) = v8_string(scope, &text)
    {
        rv.set(text.into());
    }
}

pub(super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if web_api_interfaces::CSSMathValue::is_instance(scope, object) {
        return math::serialize(scope, object);
    }
    if web_api_interfaces::CSSUnparsedValue::is_instance(scope, object) {
        return unparsed::serialize(scope, object);
    }
    if web_api_interfaces::CSSTransformValue::is_instance(scope, object) {
        return transforms::serialize(scope, object);
    }
    if web_api_interfaces::CSSImageValue::is_instance(scope, object) {
        return Some(IMAGE.get(scope, object)?.to_css_string());
    }
    if let Some((_, value)) = OPAQUE.get(scope, object) {
        return value.css_text();
    }
    moli_webapi::css_values::serialize_style_value(scope, object)
}
