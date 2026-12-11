use super::*;
use crate::{native_bridge::element::ComputedTypedStyleValue, web_api_interfaces};
use moli_css_parse::{
    CssDeclaredNumericValue, CssDeclaredUnitValue, TypedImageValue, TypedStyleValueList,
};
use moli_webapi::css_values::{CssKeywordValueObjectDeclaration, css_keyword_value, image_value};
pub(super) use moli_webapi::css_values::{
    associated_property, css_unit_value_number, css_unit_value_unit, keyword_value,
    normalize_unit_name, opaque_style_value, style_value_from_text, unit_value,
};
use style::{
    Atom,
    properties::ComputedValues,
    properties_and_values::value::{ComputedValueComponent, ValueInner},
    typed_om::{NumericValue, ToTyped, TypedValue, UnitValue},
};
use style_traits::ToCss;

mod number;

const OPAQUE_DECLARATION_TEXT_SLOT: &str = "__moliOpaqueDeclarationText";

fn opaque_declaration_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    css_text: &str,
    declaration_text: Option<&str>,
) -> v8::Local<'s, v8::Object> {
    let value = opaque_style_value(scope, property, css_text);
    if let Some(text) = declaration_text.and_then(|text| v8_string(scope, text)) {
        set_private_value(scope, value, OPAQUE_DECLARATION_TEXT_SLOT, text.into());
    }
    value
}

pub(super) fn from_parsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    source: &str,
    parsed: moli_css_parse::ParsedTypedStyleValue,
    typed_values: Option<&[Option<CssDeclaredNumericValue>]>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Some(typed) = parsed.values.filter(|list| !list.is_empty()) else {
        return vec![opaque_declaration_value(
            scope,
            property,
            &parsed.css_text,
            parsed.declaration_text.as_deref(),
        )];
    };
    let typed = match typed {
        TypedStyleValueList::Native(typed) => typed,
        TypedStyleValueList::Images(images) => return image_values(scope, images),
        TypedStyleValueList::Easings(easings) => {
            return easing_values(scope, property, easings, &parsed.css_text);
        }
    };
    // Stylo determines whether this property is list-valued. Only subdivide
    // its serialization when that projection has multiple items; a shorthand
    // or unsupported property can contain commas without becoming a list.
    let texts = if typed.values.len() == 1 {
        vec![parsed.css_text.clone()]
    } else {
        top_level_comma_separated_component_values(&parsed.css_text).unwrap_or_default()
    };
    if texts.len() != typed.values.len() {
        return vec![opaque_style_value(scope, property, &parsed.css_text)];
    }
    let sources = if typed.values.len() == 1 {
        vec![source.to_owned()]
    } else {
        crate::css_style::top_level_comma_separated_component_sources(source).unwrap_or_default()
    };
    let typed_values = typed_values.filter(|values| values.len() == typed.values.len());
    typed
        .values
        .into_iter()
        .zip(texts)
        .enumerate()
        .map(|(index, (value, text))| {
            if let Some(Some(retained)) = typed_values.and_then(|values| values.get(index)) {
                return math::reify_declared_numeric(scope, retained);
            }
            Some(match value {
                TypedValue::Unparsed(parts) => super::unparsed::from_native(scope, parts),
                TypedValue::Keyword(keyword) => CssKeywordValueObjectDeclaration::new(keyword.0)
                    .bind(scope)
                    .expect("CSSKeywordValue declaration should bind"),
                TypedValue::Numeric(NumericValue::Unit(unit)) => {
                    let unit = projected_unit(sources.get(index).map(String::as_str), &unit);
                    unit_value(scope, unit.value, unit.unit)
                }
                TypedValue::Transform(value) => transforms::from_native(scope, &value)?,
                TypedValue::Numeric(value @ NumericValue::Math(_)) => math::from_declared(
                    scope,
                    sources.get(index).map_or(text.as_str(), String::as_str),
                    &value,
                )?,
                TypedValue::Image(_) => image_value(scope, text.trim()),
            })
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn projected_unit(source: Option<&str>, unit: &UnitValue) -> CssDeclaredUnitValue {
    CssDeclaredUnitValue {
        value: source
            .and_then(|text| number::from_literal(text, unit.unit_str()))
            .unwrap_or_else(|| f64::from(unit.value)),
        unit: native_unit_name(unit.unit_str()).to_owned(),
    }
}

pub(super) fn snapshot_projected_numeric<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: &str,
    value: &NumericValue,
) -> Option<CssDeclaredNumericValue> {
    match value {
        NumericValue::Unit(unit) => Some(CssDeclaredNumericValue::Unit(projected_unit(
            Some(source),
            unit,
        ))),
        NumericValue::Math(_) => {
            let object = math::from_declared(scope, source, value)?;
            math::snapshot_declared_math(scope, object)
        }
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = crate::web_api_interfaces::CSSStyleValue, enumerable)]
struct CssStyleValueSerializationDeclaration {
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
        CssStyleValueSerializationDeclaration::initialize_prototype_template(scope, prototype);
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
    if let Some(text) = serialize(scope, args.this()).and_then(|text| v8_string(scope, &text)) {
        rv.set(text.into());
    }
}

/// Serializes genuine CSSStyleValue internal slots, never author-overridable
/// toString/value/unit properties. Callers must first validate the native brand.
pub(super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if crate::web_api_interfaces::CSSTransformValue::is_instance(scope, value) {
        return super::transforms::serialize(scope, value);
    }
    if crate::web_api_interfaces::CSSUnparsedValue::is_instance(scope, value) {
        return super::unparsed::serialize(scope, value);
    }
    if web_api_interfaces::CSSColorValue::is_instance(scope, value) {
        return super::colors::serialize(scope, value);
    }
    if web_api_interfaces::CSSMathValue::is_instance(scope, value) {
        return super::math::serialize(scope, value);
    }
    if let Some(unit) = css_unit_value_unit(scope, value) {
        let value = css_unit_value_number(scope, value)?;
        let number = moli_css_parse::serialize_css_number(value);
        return Some(if !value.is_finite() {
            if unit == "number" {
                format!("calc({number})")
            } else {
                format!(
                    "calc({number} * 1{})",
                    if unit == "percent" { "%" } else { &unit }
                )
            }
        } else {
            match unit.as_str() {
                "number" => number,
                "percent" => format!("{number}%"),
                _ => format!("{number}{unit}"),
            }
        });
    }
    if let Some(keyword) = css_keyword_value(scope, value) {
        let mut text = String::new();
        cssparser::serialize_identifier(&keyword, &mut text).ok()?;
        return Some(text);
    }
    moli_webapi::css_values::style_value_text(scope, value)
}

pub(super) fn serialize_for_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Some(text) = get_private_value(scope, value, OPAQUE_DECLARATION_TEXT_SLOT)
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
    {
        return Some(text.to_rust_string_lossy(scope));
    }
    serialize(scope, value)
}

fn image_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    images: Vec<TypedImageValue>,
) -> Vec<v8::Local<'s, v8::Object>> {
    images
        .into_iter()
        .map(|value| match value {
            TypedImageValue::None => CssKeywordValueObjectDeclaration::new("none".into())
                .bind(scope)
                .expect("CSSKeywordValue declaration should bind"),
            TypedImageValue::Image(text) => image_value(scope, &text),
        })
        .collect()
}

pub(super) fn easing_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    easings: Vec<moli_css_parse::TypedEasingValue>,
    text: &str,
) -> Vec<v8::Local<'s, v8::Object>> {
    // A functional easing makes the whole declaration unsupported in Typed
    // OM. Keep one property-associated CSSStyleValue, including mixed lists.
    // The native iterations remain available to validate append() separately.
    if easings
        .iter()
        .any(|value| matches!(value, moli_css_parse::TypedEasingValue::Function(_)))
    {
        return vec![opaque_style_value(scope, property, text)];
    }
    easings
        .into_iter()
        .map(|value| match value {
            moli_css_parse::TypedEasingValue::Keyword(keyword) => keyword_value(scope, keyword),
            moli_css_parse::TypedEasingValue::Function(text) => {
                opaque_style_value(scope, property, &text)
            }
        })
        .collect()
}

pub(super) fn from_computed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    value: ComputedTypedStyleValue,
) -> Vec<v8::Local<'s, v8::Object>> {
    let parsed = match value {
        ComputedTypedStyleValue::Declaration(parsed) => parsed,
        ComputedTypedStyleValue::CustomProperty { style, name } => {
            return computed_custom_property_values(scope, property, &style, &name);
        }
    };
    let Some(typed) = parsed.values.filter(|list| !list.is_empty()) else {
        return vec![opaque_declaration_value(
            scope,
            property,
            &parsed.css_text,
            parsed.declaration_text.as_deref(),
        )];
    };
    let typed = match typed {
        TypedStyleValueList::Native(typed) => typed,
        TypedStyleValueList::Images(images) => return image_values(scope, images),
        TypedStyleValueList::Easings(easings) => {
            return easing_values(scope, property, easings, &parsed.css_text);
        }
    };
    let texts = if typed.values.len() == 1 {
        vec![parsed.css_text.clone()]
    } else {
        top_level_comma_separated_component_values(&parsed.css_text).unwrap_or_default()
    };
    if texts.len() != typed.values.len() {
        return vec![opaque_style_value(scope, property, &parsed.css_text)];
    }
    typed
        .values
        .iter()
        .zip(texts)
        .map(|(value, text)| {
            Some(match value {
                TypedValue::Numeric(value) => math::from_native(scope, value)?,
                TypedValue::Keyword(keyword) => {
                    CssKeywordValueObjectDeclaration::new(keyword.0.clone())
                        .bind(scope)
                        .expect("CSSKeywordValue declaration should bind")
                }
                TypedValue::Unparsed(parts) => unparsed::from_native(scope, parts.clone()),
                TypedValue::Transform(value) => transforms::from_native(scope, value)?,
                TypedValue::Image(_) => image_value(scope, &text),
            })
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn computed_custom_property_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    style: &ComputedValues,
    name: &Atom,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Some(value) = style.custom_properties().get_for_cssom(name) else {
        return Vec::new();
    };
    // The cascade has already selected the active registration and grammar
    // branch. Keep its component boundaries, including space-separated lists.
    match value.inner() {
        ValueInner::Universal(tokens) => {
            moli_css_parse::reify_unparsed_style_value(tokens.css_text(), None)
                .map(|parts| unparsed::from_native(scope, parts))
                .into_iter()
                .collect()
        }
        ValueInner::Component(value) => vec![custom_property_component(scope, property, value)],
        ValueInner::List(list) => list
            .components
            .iter()
            .map(|value| custom_property_component(scope, property, value))
            .collect(),
    }
}

fn custom_property_component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    component: &ComputedValueComponent,
) -> v8::Local<'s, v8::Object> {
    use ComputedValueComponent as Value;
    let typed = match component {
        Value::Length(value) => value.to_numeric_value(),
        Value::Number(value) => value.to_numeric_value(),
        Value::Percentage(value) => value.to_numeric_value(),
        Value::LengthPercentage(value) => value.to_numeric_value(),
        Value::Integer(value) => value.to_numeric_value(),
        Value::Angle(value) => value.to_numeric_value(),
        Value::Time(value) => value.to_numeric_value(),
        Value::Resolution(value) => value.to_numeric_value(),
        Value::CustomIdent(value) => return keyword_value(scope, value.0.to_string()),
        Value::Image(value) => return image_value(scope, &value.to_css_string()),
        Value::TransformFunction(value) => {
            if let Some(TypedValue::Transform(transform)) = value.to_typed_value()
                && let [component] = transform.as_slice()
                && let Some(value) = transforms::from_native_component(scope, component)
            {
                return value;
            }
            None
        }
        Value::TransformList(value) => {
            if let Some(TypedValue::Transform(transform)) = value.to_typed_value()
                && let Some(value) = transforms::from_native(scope, &transform)
            {
                return value;
            }
            None
        }
        Value::Color(_) | Value::Url(_) | Value::String(_) => None,
    };
    typed
        .as_ref()
        .and_then(|value| math::from_native(scope, value))
        .unwrap_or_else(|| opaque_style_value(scope, property, &component.to_css_string()))
}

/// Use the Typed OM unit identifier at the style-engine boundary. Percentages
/// serialize with `%`, but native numeric projections may already use `percent`.
pub(super) fn native_unit_name(unit: &str) -> &str {
    if unit == "%" { "percent" } else { unit }
}
