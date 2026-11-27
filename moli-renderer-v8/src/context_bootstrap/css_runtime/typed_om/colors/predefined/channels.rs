use super::*;
use crate::util::call_script_visible_function;

#[derive(WebApiObject)]
#[webapi(plain)]
struct ChannelsHandler<'s> {
    #[webapi(prototype, value = v8::null(scope))]
    prototype: (),
    reflect_get: v8::Local<'s, v8::Function>,
    reflect_set: v8::Local<'s, v8::Function>,
    reflect_define_property: v8::Local<'s, v8::Function>,
    #[webapi(method, callback = get, length = 3, data = self.reflect_get)]
    get: (),
    #[webapi(method, callback = set, length = 4, data = self.reflect_set)]
    set: (),
    #[webapi(method, callback = has, length = 2)]
    has: (),
    #[webapi(method = "defineProperty", callback = define, length = 3, data = self.reflect_define_property)]
    define_property: (),
    #[webapi(method = "deleteProperty", callback = delete, length = 2)]
    delete_property: (),
    #[webapi(method = "preventExtensions", callback = prevent_extensions, length = 1)]
    prevent_extensions: (),
}

pub(super) fn new<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let get = moli_webapi_declare::web_api_reflect_get(scope)?;
    let set = moli_webapi_declare::web_api_reflect_set(scope)?;
    let define_property = moli_webapi_declare::web_api_reflect_define_property(scope)?;
    let handler = ChannelsHandler::new(get, set, define_property)
        .bind(scope)
        .ok()?;
    // The dense target stores the backing list. Its own keys and descriptors
    // already match the observable array's as long as writes use its traps.
    let array = v8::Array::new_with_elements(scope, values);
    v8::Proxy::new(scope, array.into(), handler).map(Into::into)
}

pub(super) fn target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let proxy = v8::Local::<v8::Proxy>::try_from(object).ok()?;
    v8::Local::<v8::Array>::try_from(proxy.get_target(scope)).ok()
}

pub(super) fn replace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    components: Vec<Operand<'s>>,
) {
    if set_backing_length(scope, array, 0) != Some(true) {
        return;
    }
    for (index, operand) in components.into_iter().enumerate() {
        let Some(value) = arguments::rectify(scope, operand, ComponentType::Percent) else {
            return;
        };
        if create_entry(scope, array, index as u32, value) != Some(true) {
            return;
        }
    }
}

enum Property {
    Length,
    Index(u32),
    Other,
}

impl Property {
    fn from_key(scope: &mut v8::PinScope<'_, '_>, key: v8::Local<'_, v8::Value>) -> Self {
        let Ok(key) = v8::Local::<v8::String>::try_from(key) else {
            return Self::Other;
        };
        let key = key.to_rust_string_lossy(scope);
        if key == "length" {
            return Self::Length;
        }
        if let Ok(index) = key.parse::<u32>()
            && index != u32::MAX
            && index.to_string() == key
        {
            return Self::Index(index);
        }
        Self::Other
    }
}

fn backing_array<'s>(args: &v8::FunctionCallbackArguments<'s>) -> v8::Local<'s, v8::Array> {
    v8::Local::<v8::Array>::try_from(args.get(0)).expect("native color channel array")
}

fn reflect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    count: i32,
) -> Option<v8::Local<'s, v8::Value>> {
    let method = v8::Local::<v8::Function>::try_from(args.data()).expect("captured Reflect method");
    let forwarded = (0..count).map(|index| args.get(index)).collect::<Vec<_>>();
    let receiver = v8::undefined(scope).into();
    call_script_visible_function(
        scope,
        method,
        receiver,
        &forwarded,
        "CSSColor.channels property access",
    )
}

fn get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let array = backing_array(&args);
    let value = match Property::from_key(scope, args.get(1)) {
        Property::Length => Some(v8::Integer::new_from_unsigned(scope, array.length()).into()),
        Property::Index(index) if index < array.length() => array.get_index(scope, index),
        Property::Index(_) => None,
        Property::Other => reflect(scope, &args, 3),
    };
    if let Some(value) = value {
        rv.set(value);
    }
}

fn set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let array = backing_array(&args);
    let result = match Property::from_key(scope, args.get(1)) {
        Property::Length => set_length(scope, array, args.get(2)),
        Property::Index(index) => set_index(scope, array, index, args.get(2)),
        Property::Other => {
            if let Some(value) = reflect(scope, &args, 4) {
                rv.set(value);
            }
            return;
        }
    };
    if let Some(success) = result {
        rv.set_bool(success);
    }
}

fn has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let array = backing_array(&args);
    let key = args.get(1);
    let present = match Property::from_key(scope, key) {
        Property::Length => Some(true),
        Property::Index(index) => Some(index < array.length()),
        Property::Other => array.has(scope, key),
    };
    if let Some(present) = present {
        rv.set_bool(present);
    }
}

fn delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let array = backing_array(&args);
    let key = args.get(1);
    let result = match Property::from_key(scope, key) {
        Property::Length => Some(false),
        Property::Index(index) if index + 1 == array.length() => {
            set_backing_length(scope, array, index)
        }
        Property::Index(_) => Some(false),
        Property::Other => array.delete(scope, key),
    };
    if let Some(deleted) = result {
        rv.set_bool(deleted);
    }
}

fn define<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let array = backing_array(&args);
    let property = Property::from_key(scope, args.get(1));
    if matches!(&property, Property::Other) {
        if let Some(result) = reflect(scope, &args, 3) {
            rv.set(result);
        }
        return;
    }
    let descriptor = v8::Local::<v8::Object>::try_from(args.get(2)).expect("property descriptor");
    let [getter, setter, configurable, enumerable, writable, value] = [
        "get",
        "set",
        "configurable",
        "enumerable",
        "writable",
        "value",
    ]
    .map(|name| descriptor_field(scope, descriptor, name));
    let indexed = matches!(property, Property::Index(_));
    if getter.is_some()
        || setter.is_some()
        || configurable.is_some_and(|value| value.is_true() != indexed)
        || enumerable.is_some_and(|value| value.is_true() != indexed)
        || writable.is_some_and(|value| value.is_false())
    {
        rv.set_bool(false);
        return;
    }
    let success = match (property, value) {
        (_, None) => Some(true),
        (Property::Length, Some(value)) => set_length(scope, array, value),
        (Property::Index(index), Some(value)) => set_index(scope, array, index, value),
        (Property::Other, _) => unreachable!(),
    };
    if let Some(success) = success {
        rv.set_bool(success);
    }
}

fn descriptor_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    descriptor: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key = crate::util::v8str(scope, name);
    if !descriptor.has_own_property(scope, key.into())? {
        return None;
    }
    descriptor.get(scope, key.into())
}

fn prevent_extensions<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_bool(false);
}

fn set_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    value: v8::Local<'s, v8::Value>,
) -> Option<bool> {
    let length = value.uint32_value(scope)?;
    if value.number_value(scope)? != f64::from(length) {
        let message = crate::util::v8str(scope, "Invalid array length");
        let exception = v8::Exception::range_error(scope, message);
        scope.throw_exception(exception);
        return None;
    }
    if length > array.length() {
        return Some(false);
    }
    set_backing_length(scope, array, length)
}

fn set_backing_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    length: u32,
) -> Option<bool> {
    let key = crate::util::v8str(scope, "length");
    let length = v8::Integer::new_from_unsigned(scope, length);
    array.set(scope, key.into(), length.into())
}

fn set_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
) -> Option<bool> {
    if index > array.length() {
        return Some(false);
    }
    let realm = scope.get_current_context();
    let operand = arguments::convert(
        scope,
        value,
        OperandType::Component,
        webidl::Context::member("CSSColor", "channels"),
    )?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let value = arguments::rectify(scope, operand, ComponentType::Percent)?;
    if index > array.length() {
        return Some(false);
    }
    create_entry(scope, array, index, value)
}

fn create_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: u32,
    value: v8::Local<'s, v8::Object>,
) -> Option<bool> {
    let key = v8_string(scope, &index.to_string())?;
    array.create_data_property(scope, key.into(), value.into())
}
