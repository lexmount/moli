use super::*;
use crate::native_bridge::element::StyleMapValue;
use crate::web_api_interfaces;
use style::typed_om::{NumericValue, TypedValue};
use style_traits::ToCss;

pub(super) use moli_webapi::css_values::{
    css_unit_value_number, css_unit_value_unit, new_keyword_value as keyword_value,
    new_unit_value as unit_value, normalize_unit_name,
};

pub(super) fn native_unit_name(unit: String) -> String {
    if unit == "%" {
        "percent".to_owned()
    } else {
        unit
    }
}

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

impl StyleMapValue {
    pub(super) fn bind<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        property: &str,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let value = match self {
            Self::SpecifiedUnit(unit) => {
                let calc = unit.is_calculation();
                let object = unit_value(scope, unit.value, unit.unit);
                return if calc {
                    math::unit_calculation(scope, object)
                } else {
                    Some(object)
                };
            }
            Self::SpecifiedCalculation(value) => return math::from_calculation(scope, &value),
            Self::Typed(value) => value,
            Self::Opaque(text) => {
                let object = moli_webapi::css_values::new_style_value(scope, text);
                let name = v8_string(scope, property)?;
                set_private_value(scope, object, ASSOCIATED_PROPERTY, name.into());
                return Some(object);
            }
        };
        // Exhaustive so a new Stylo representation must choose a Web API binding.
        Some(match value {
            TypedValue::Keyword(keyword) => keyword_value(scope, keyword.0),
            TypedValue::Numeric(NumericValue::Unit(unit)) => {
                unit_value(scope, f64::from(unit.value), native_unit_name(unit.unit))
            }
            TypedValue::Numeric(value) => math::from_native(scope, &value)?,
            TypedValue::Unparsed(segments) => unparsed::from_native(scope, segments),
            TypedValue::Transform(value) => transforms::from_native(scope, &value)?,
            TypedValue::Image(image) => {
                moli_webapi::css_values::new_image_value(scope, image.to_css_string())
            }
        })
    }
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
    moli_webapi::css_values::serialize_style_value(scope, object)
}
