use super::*;
use crate::native_bridge::element::StyleMapValue;
use crate::native_value_slot::NativeValueSlot;
use crate::web_api_interfaces;
use style::moli_declaration_block::SpecifiedInput;
use style::servo_arc::Arc;
use style::typed_om::{
    ImageValue, NumericValue, TypedValue, expression::NumericNode, sum_value::canonical_unit,
};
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

const DECLARATION_TEXT: &str = "__moliOpaqueDeclarationText";
const ASSOCIATED_PROPERTY: &str = "__moliOpaqueStyleValueProperty";

pub(super) fn associated_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let name = get_private_value(scope, object, ASSOCIATED_PROPERTY)?;
    Some(
        v8::Local::<v8::String>::try_from(name)
            .ok()?
            .to_rust_string_lossy(scope),
    )
}

pub(super) fn declaration_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let value = get_private_value(scope, object, DECLARATION_TEXT)?;
    Some(
        v8::Local::<v8::String>::try_from(value)
            .ok()?
            .to_rust_string_lossy(scope),
    )
}

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: StyleMapValue,
    property: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let value = match item {
        StyleMapValue::Specified(SpecifiedInput::Keyword(value)) => {
            return Some(keyword_value(scope, value));
        }
        StyleMapValue::Component { text, declaration } => {
            let object = bind(scope, StyleMapValue::Opaque(text), property)?;
            let source = v8_string(scope, &declaration)?;
            set_private_value(scope, object, DECLARATION_TEXT, source.into());
            return Some(object);
        }
        StyleMapValue::TransformComponent(value) => {
            return transforms::from_native_component(scope, &value);
        }
        StyleMapValue::Specified(SpecifiedInput::Math(mut nodes)) => {
            // Reify each operand in its canonical unit without folding the
            // expression or changing the declaration used by the cascade.
            for node in &mut nodes {
                if let NumericNode::Unit(unit) = node {
                    let (name, ratio) = canonical_unit(&unit.unit);
                    if name != unit.unit {
                        unit.value *= ratio;
                        unit.unit = name.to_owned();
                    }
                }
            }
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
        StyleMapValue::Opaque(text) => {
            let object = moli_webapi::css_values::new_style_value(scope, text);
            let name = v8_string(scope, property)?;
            set_private_value(scope, object, ASSOCIATED_PROPERTY, name.into());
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
        TypedValue::Unparsed(segments) => unparsed::from_native(scope, segments, true),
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
    if web_api_interfaces::CSSColorValue::is_instance(scope, object) {
        return super::colors::serialize(scope, object);
    }
    if web_api_interfaces::CSSTransformValue::is_instance(scope, object) {
        return transforms::serialize(scope, object);
    }
    if web_api_interfaces::CSSImageValue::is_instance(scope, object) {
        return Some(IMAGE.get(scope, object)?.to_css_string());
    }
    moli_webapi::css_values::serialize_style_value(scope, object)
}
