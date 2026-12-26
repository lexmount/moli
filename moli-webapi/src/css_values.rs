use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    get_private_object, get_private_value, set_private_value, throw_type_error, v8_string,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

const CSS_STYLE_VALUE_TEXT_SLOT: &str = "__moliCssStyleValueText";
const CSS_KEYWORD_VALUE_VALUE_SLOT: &str = "__moliCssKeywordValueValue";
const CSS_UNIT_VALUE_VALUE_SLOT: &str = "__moliCssUnitValueValue";
const CSS_UNIT_VALUE_UNIT_SLOT: &str = "__moliCssUnitValueUnit";

mod numeric_array;
pub use numeric_array::new as new_numeric_array;

mod factories;
use factories::VALID_UNIT_NAMES;
pub use factories::install as install_numeric_factories;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSStyleValue)]
struct CssStyleValueObjectDeclaration {
    #[webapi(slot = CSS_STYLE_VALUE_TEXT_SLOT)]
    text: String,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSKeywordValue)]
struct CssKeywordValueObjectDeclaration {
    #[webapi(slot = CSS_KEYWORD_VALUE_VALUE_SLOT)]
    value: String,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSUnitValue)]
struct CssUnitValueObjectDeclaration {
    #[webapi(slot = CSS_UNIT_VALUE_VALUE_SLOT)]
    value: f64,
    #[webapi(slot = CSS_UNIT_VALUE_UNIT_SLOT)]
    unit: String,
}

const STYLE_PROPERTY_MAP_STYLE_SLOT: &str = "__moliStylePropertyMapStyle";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StylePropertyMapReadOnly)]
struct ComputedStylePropertyMapDeclaration<'s> {
    #[webapi(slot = STYLE_PROPERTY_MAP_STYLE_SLOT)]
    style: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StylePropertyMap)]
struct DeclaredStylePropertyMapDeclaration<'s> {
    #[webapi(slot = STYLE_PROPERTY_MAP_STYLE_SLOT)]
    owner: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSKeywordValue, enumerable)]
struct CssKeywordValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = css_keyword_value_value_getter_callback,
        resolved_setter = css_keyword_value_value_setter_callback
    )]
    value: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable)]
struct CssStyleValuePrototypeDeclaration {
    #[webapi(method = "toString", resolved_callback = css_style_value_to_string_callback, length = 0)]
    to_string: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSUnitValue, enumerable)]
struct CssUnitValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = css_unit_value_value_getter_callback,
        resolved_setter = css_unit_value_value_setter_callback
    )]
    value: (),
    #[webapi(accessor_property, resolved_getter = css_unit_value_unit_getter_callback)]
    unit: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSUnitValue")]
struct CssUnitValueConstructorArgs {
    #[webidl(required, converter = "double")]
    value: f64,
    #[webidl(required)]
    unit: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSKeywordValue")]
struct CssKeywordValueConstructorArgs {
    #[webidl(required)]
    keyword: String,
}

pub fn new_style_property_map_read_only<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    ComputedStylePropertyMapDeclaration::new(style)
        .bind(scope)
        .expect("computed StylePropertyMap declaration should bind")
}

pub fn new_declared_style_property_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    DeclaredStylePropertyMapDeclaration::new(owner)
        .bind(scope)
        .expect("declared StylePropertyMap should bind")
}

pub fn style_property_map_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_object(scope, map, STYLE_PROPERTY_MAP_STYLE_SLOT)
}

pub fn install_typed_value_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "CSSStyleValue" => {
            CssStyleValuePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "CSSKeywordValue" => {
            CssKeywordValuePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "CSSNumericArray" => numeric_array::install(scope, template),
        "CSSUnitValue" => {
            CssUnitValuePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
}

pub fn css_keyword_value_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'CSSKeywordValue': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssKeywordValueConstructorArgs>(scope, &args) else {
        return;
    };
    if parsed.keyword.is_empty() {
        throw_type_error(scope, "CSSKeywordValue does not support empty strings");
        return;
    }
    CssKeywordValueObjectDeclaration::new(parsed.keyword)
        .initialize(scope, args.this())
        .expect("CSSKeywordValue declaration should initialize");
    rv.set(args.this().into());
}

pub fn css_unit_value_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'CSSUnitValue': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssUnitValueConstructorArgs>(scope, &args) else {
        return;
    };
    let Some(unit) = normalize_unit_name(&parsed.unit) else {
        throw_type_error(scope, &format!("Invalid unit: {}", parsed.unit));
        return;
    };
    CssUnitValueObjectDeclaration::new(parsed.value, unit)
        .initialize(scope, args.this())
        .expect("CSSUnitValue declaration should initialize");
    rv.set(args.this().into());
}

pub fn new_keyword_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: String,
) -> v8::Local<'s, v8::Object> {
    CssKeywordValueObjectDeclaration::new(value)
        .bind(scope)
        .expect("CSSKeywordValue declaration should bind")
}

pub fn new_style_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: String,
) -> v8::Local<'s, v8::Object> {
    CssStyleValueObjectDeclaration::new(text)
        .bind(scope)
        .expect("CSSStyleValue declaration should bind")
}

pub fn normalize_unit_name(unit: &str) -> Option<String> {
    if unit == "%" {
        return Some("percent".to_owned());
    }
    let unit = unit.to_ascii_lowercase();
    VALID_UNIT_NAMES.contains(&unit.as_str()).then_some(unit)
}

pub fn new_unit_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: f64,
    unit: String,
) -> v8::Local<'s, v8::Object> {
    CssUnitValueObjectDeclaration::new(value, unit)
        .bind(scope)
        .expect("CSSUnitValue declaration should bind")
}

pub fn serialize_unit_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let unit = css_unit_value_unit(scope, object)?;
    let value = css_unit_value_number(scope, object)?;
    Some(serialize_unit(value, &unit))
}

pub fn unit_suffix(unit: &str) -> &str {
    match unit {
        "number" => "",
        "percent" => "%",
        other => other,
    }
}

pub fn serialize_unit(value: f64, unit: &str) -> String {
    let number = match value {
        f64::INFINITY => "infinity".to_owned(),
        f64::NEG_INFINITY => "-infinity".to_owned(),
        _ => moli_css_parse::format_css_numeric_literal(value),
    };
    let suffix = unit_suffix(unit);
    if value.is_finite() {
        format!("{number}{suffix}")
    } else if suffix.is_empty() {
        number
    } else {
        format!("{number} * 1{suffix}")
    }
}

/// Read the internal scalar or serialized value without calling author code.
pub fn serialize_style_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Some(text) = serialize_unit_value(scope, object) {
        return Some(text);
    }
    if let Some(keyword) = css_keyword_value(scope, object) {
        let mut text = String::with_capacity(keyword.len());
        cssparser::serialize_identifier(&keyword, &mut text)
            .expect("writing to a String cannot fail");
        return Some(text);
    }
    let text = get_private_value(scope, object, CSS_STYLE_VALUE_TEXT_SLOT)?;
    Some(
        v8::Local::<v8::String>::try_from(text)
            .ok()?
            .to_rust_string_lossy(scope),
    )
}

fn css_style_value_to_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(text) = serialize_style_value(scope, instance.target())
        && let Some(text) = v8_string(scope, &text)
    {
        rv.set(text.into());
    }
}

fn css_keyword_value_value_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(keyword) = css_keyword_value(scope, instance.target()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(keyword) = v8_string(scope, &keyword) {
        rv.set(keyword.into());
    }
}

fn css_keyword_value_value_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if css_keyword_value(scope, instance.target()).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let keyword = match webidl::convert::<webidl::DomString>(
        scope,
        args.get(0),
        webidl::Context::member("CSSKeywordValue", "value"),
    ) {
        Ok(keyword) => keyword.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if keyword.is_empty() {
        throw_type_error(scope, "CSSKeywordValue does not support empty strings");
        return;
    }
    if let Some(keyword) = v8_string(scope, &keyword) {
        set_private_value(
            scope,
            instance.target(),
            CSS_KEYWORD_VALUE_VALUE_SLOT,
            keyword.into(),
        );
    }
    rv.set_undefined();
}

fn css_unit_value_value_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(value) = css_unit_value_number(scope, instance.target()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(v8::Number::new(scope, value).into());
}

fn css_unit_value_value_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if css_unit_value_unit(scope, instance.target()).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let value = match webidl::convert::<webidl::Double>(
        scope,
        args.get(0),
        webidl::Context::member("CSSUnitValue", "value"),
    ) {
        Ok(value) => f64::from(value),
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    set_private_value(
        scope,
        instance.target(),
        CSS_UNIT_VALUE_VALUE_SLOT,
        v8::Number::new(scope, value).into(),
    );
    rv.set_undefined();
}

fn css_unit_value_unit_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(unit) = css_unit_value_unit(scope, instance.target()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(unit) = v8_string(scope, &unit) {
        rv.set(unit.into());
    }
}

pub fn css_unit_value_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    get_private_value(scope, receiver, CSS_UNIT_VALUE_VALUE_SLOT)
        .and_then(|value| value.number_value(scope))
}

pub fn css_keyword_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<String> {
    get_private_value(scope, receiver, CSS_KEYWORD_VALUE_VALUE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

pub fn css_unit_value_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<String> {
    get_private_value(scope, receiver, CSS_UNIT_VALUE_UNIT_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}
