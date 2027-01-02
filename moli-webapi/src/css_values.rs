use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    CachedPrivateSlot, get_private_object, get_private_value, throw_type_error, v8_string, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};
use moli_webidl as webidl;

const CSS_KEYWORD_VALUE_VALUE_SLOT: &str = "__moliCssKeywordValueValue";
const CSS_UNIT_VALUE_VALUE_SLOT: &str = "__moliCssUnitValueValue";
const CSS_UNIT_VALUE_UNIT_SLOT: &str = "__moliCssUnitValueUnit";

mod numeric_array;
pub use numeric_array::new as new_numeric_array;

mod factories;
use factories::VALID_UNIT_NAMES;
pub use factories::{install as install_numeric_factories, worker_css_namespace_getter};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSKeywordValue)]
struct CssKeywordValueObjectDeclaration {
    #[webapi(slot = CSS_KEYWORD_VALUE_VALUE_SLOT)]
    value: String,
}

struct UnitNumber;
impl CachedPrivateSlot for UnitNumber {
    const NAME: &'static str = CSS_UNIT_VALUE_VALUE_SLOT;
}

struct UnitName;
impl CachedPrivateSlot for UnitName {
    const NAME: &'static str = CSS_UNIT_VALUE_UNIT_SLOT;
}

/// Private names shared only within the current handle scope. Lists and color
/// channels allocate independent CSSUnitValues with the same two slots.
#[derive(Clone, Copy)]
pub struct UnitValueSlots<'s> {
    value: v8::Local<'s, v8::Private>,
    unit: v8::Local<'s, v8::Private>,
}

impl<'s> UnitValueSlots<'s> {
    pub fn new(scope: &mut v8::PinScope<'s, '_>) -> Self {
        Self {
            value: UnitNumber::key(scope).expect("value slot"),
            unit: UnitName::key(scope).expect("unit slot"),
        }
    }

    /// Fill the slots of an instance already branded as a CSSUnitValue.
    pub fn write(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        value: f64,
        unit: v8::Local<'s, v8::String>,
    ) -> v8::Local<'s, v8::Object> {
        let _ = object.set_private(scope, self.value, v8::Number::new(scope, value).into());
        let _ = object.set_private(scope, self.unit, unit.into());
        object
    }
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
#[webapi(interface = web_api_interfaces::CSSKeywordValue, enumerable, signature)]
struct CssKeywordValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = css_value_getter,
        resolved_setter = css_keyword_value_value_setter_callback,
        data = v8str(scope, CSS_KEYWORD_VALUE_VALUE_SLOT)
    )]
    value: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleValue, enumerable, signature)]
struct CssStyleValuePrototypeDeclaration {
    #[webapi(method = "toString", resolved_callback = css_style_value_to_string_callback, length = 0)]
    to_string: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSUnitValue, enumerable, signature)]
struct CssUnitValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = unit_value_getter::<UnitNumber>,
        resolved_setter = css_unit_value_value_setter_callback
    )]
    value: (),
    #[webapi(accessor_property, resolved_getter = unit_value_getter::<UnitName>)]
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
    let unit = v8_string(scope, &unit).expect("validated CSS unit");
    bind_unit_value(scope, Some(args.this()), parsed.value, unit);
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
    unit: &str,
) -> v8::Local<'s, v8::Object> {
    let unit = v8_string(scope, unit).expect("CSS numeric unit");
    bind_unit_value(scope, None, value, unit)
}

/// Initialize a known receiver or bind the unit in the current realm.
pub fn bind_unit_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    value: f64,
    unit: v8::Local<'s, v8::String>,
) -> v8::Local<'s, v8::Object> {
    let interface = web_api_interfaces::CSSUnitValue::DESCRIPTOR;
    let object = if let Some(object) = receiver {
        interface
            .initialize(scope, object)
            .expect("CSSUnitValue receiver");
        object
    } else {
        let (allocation, _) = interface
            .allocate_for_binding(scope, false)
            .expect("CSSUnitValue allocation");
        allocation
            .finish(scope, interface)
            .expect("CSSUnitValue declaration should bind");
        allocation.object()
    };
    UnitValueSlots::new(scope).write(scope, object, value, unit)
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

/// Read an internal numeric or keyword value without calling author code.
pub fn serialize_style_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Some(text) = serialize_unit_value(scope, object) {
        return Some(text);
    }
    let keyword = css_keyword_value(scope, object)?;
    let mut text = String::with_capacity(keyword.len());
    cssparser::serialize_identifier(&keyword, &mut text).expect("writing to a String cannot fail");
    Some(text)
}

fn css_style_value_to_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(text) = serialize_style_value(scope, instance.target())
        && let Some(text) = v8_string(scope, &text)
    {
        rv.set(text.into());
    }
}

fn css_value_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> v8::Local<'s, v8::Private> {
    let name = v8::Local::<v8::String>::try_from(args.data()).expect("CSS value slot");
    v8::Private::for_api(scope, Some(name))
}

// Validate the slot before converting an argument that can run author code.
fn css_value_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    key: v8::Local<'s, v8::Private>,
) -> Option<v8::Local<'s, v8::Value>> {
    let value = instance.target().get_private(scope, key)?;
    if value.is_undefined() {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    Some(value)
}

/// Return the resolved receiver's declared CSS slot without converting through Rust.
pub fn css_value_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let key = css_value_key(scope, &args);
    if let Some(value) = css_value_slot(scope, instance, key) {
        rv.set(value);
    }
}

fn css_keyword_value_value_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let key = css_value_key(scope, &args);
    if css_value_slot(scope, instance, key).is_none() {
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
        let _ = instance.target().set_private(scope, key, keyword.into());
    }
    rv.set_undefined();
}

fn unit_value_getter<'s, Slot: CachedPrivateSlot>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(key) = Slot::key(scope)
        && let Some(value) = css_value_slot(scope, instance, key)
    {
        rv.set(value);
    }
}

fn css_unit_value_value_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(key) = UnitNumber::key(scope) else {
        return;
    };
    if css_value_slot(scope, instance, key).is_none() {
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
    let _ = instance
        .target()
        .set_private(scope, key, v8::Number::new(scope, value).into());
    rv.set_undefined();
}

pub fn css_unit_value_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    UnitNumber::get(scope, receiver).and_then(|value| value.number_value(scope))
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
    UnitName::get(scope, receiver)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}
