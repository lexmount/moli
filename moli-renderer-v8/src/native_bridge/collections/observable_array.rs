//! Dense Web IDL ObservableArray backing lists. The target owns the entries,
//! so ordinary array descriptors and ownKeys need no script-visible traps.
use super::array_index_property_name;
use crate::util::{
    call_script_visible_function, define_v8_array_data_property, get_private_object,
    get_private_value, set_private_value, throw_range_error, v8str,
};
use moli_webapi_declare::{
    WebApiObject, web_api_reflect_define_property, web_api_reflect_get, web_api_reflect_set,
};

const PROXY_SLOT: &str = "__moliObservableArrayProxy";

pub(crate) trait Element: 'static {
    const HANDLER_SLOT: &'static str;

    fn convert<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        array: v8::Local<'s, v8::Array>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<v8::Local<'s, v8::Value>>;

    fn changed<'s>(_scope: &mut v8::PinScope<'s, '_>, _array: v8::Local<'s, v8::Array>) {}
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ObservableArrayHandler<'s, T: Element> {
    _element: T,
    #[webapi(prototype, value = v8::null(scope))]
    prototype: (),
    reflect_get: v8::Local<'s, v8::Function>,
    reflect_set: v8::Local<'s, v8::Function>,
    reflect_define: v8::Local<'s, v8::Function>,
    #[webapi(method, callback = get, length = 3, data = self.reflect_get)]
    get: (),
    #[webapi(method, callback = has, length = 2)]
    has: (),
    #[webapi(method, callback = set::<T>, length = 4, data = self.reflect_set)]
    set: (),
    #[webapi(method, name = "defineProperty", callback = define_property::<T>, length = 3, data = self.reflect_define)]
    define_property: (),
    #[webapi(method, name = "deleteProperty", callback = delete_property::<T>, length = 2)]
    delete_property: (),
    #[webapi(method, name = "preventExtensions", callback = prevent_extensions)]
    prevent_extensions: (),
}

/// Each list has a stable proxy. Keep it on the holder so a repeated getter
/// never needs to look up the backing array or enter its realm.
pub(crate) fn proxy<'s, T: Element>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    element: T,
    backing: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Array>>,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(proxy) = get_private_value(scope, holder, PROXY_SLOT) {
        return Some(proxy);
    }
    let array = backing(scope)?;
    let context = array.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let handler = handler(scope, element)?;
    let proxy = v8::Proxy::new(scope, array.into(), handler)?;
    set_private_value(scope, holder, PROXY_SLOT, proxy.into());
    Some(proxy.into())
}

// Only the captured Reflect methods and the conversion policy vary between
// handlers. The target passed to each trap owns all list-specific state.
fn handler<'s, T: Element>(
    scope: &mut v8::PinScope<'s, '_>,
    element: T,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(handler) = get_private_object(scope, global, T::HANDLER_SLOT) {
        return Some(handler);
    }
    let handler = ObservableArrayHandler::new(
        element,
        web_api_reflect_get(scope)?,
        web_api_reflect_set(scope)?,
        web_api_reflect_define_property(scope)?,
    )
    .bind(scope)
    .ok()?;
    set_private_value(scope, global, T::HANDLER_SLOT, handler.into());
    Some(handler)
}

pub(crate) fn replace<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    values: impl IntoIterator<Item = T>,
    mut convert: impl FnMut(&mut v8::PinScope<'s, '_>, T) -> Option<v8::Local<'s, v8::Value>>,
) -> Option<()> {
    set_array_length(scope, array, 0)?;
    for (index, item) in values.into_iter().enumerate() {
        let value = convert(scope, item)?;
        define_v8_array_data_property(scope, array, index as u32, value)?;
    }
    Some(())
}

enum Property {
    Length,
    Index(u32),
    Other,
}

fn property(scope: &mut v8::PinScope<'_, '_>, key: v8::Local<'_, v8::Name>) -> Property {
    let Ok(key) = v8::Local::<v8::String>::try_from(key) else {
        return Property::Other;
    };
    if key.length() > 10 {
        return Property::Other;
    }
    let mut buffer = [std::mem::MaybeUninit::uninit(); 10];
    let key = key.to_rust_cow_lossy(scope, &mut buffer);
    if key == "length" {
        return Property::Length;
    }
    array_index_property_name(&key).map_or(Property::Other, Property::Index)
}

fn target_and_key<'s>(
    args: &v8::FunctionCallbackArguments<'s>,
) -> (v8::Local<'s, v8::Array>, v8::Local<'s, v8::Name>) {
    (
        v8::Local::try_from(args.get(0)).expect("observable array target"),
        v8::Local::try_from(args.get(1)).expect("proxy property key"),
    )
}

fn forward<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    values: &[v8::Local<'s, v8::Value>],
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let reflect =
        v8::Local::<v8::Function>::try_from(args.data()).expect("captured Reflect method");
    if let Some(value) = call_script_visible_function(
        scope,
        reflect,
        v8::undefined(scope).into(),
        values,
        "ObservableArray property access",
    ) {
        rv.set(value);
    }
}

fn get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (array, key) = target_and_key(&args);
    match property(scope, key) {
        Property::Index(index) => {
            if index < array.length()
                && let Some(value) = array.get_index(scope, index)
            {
                rv.set(value);
            }
        }
        Property::Length => rv.set_uint32(array.length()),
        Property::Other => forward(
            scope,
            &args,
            &[args.get(0), args.get(1), args.get(2)],
            &mut rv,
        ),
    }
}

fn has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (array, key) = target_and_key(&args);
    let present = match property(scope, key) {
        Property::Index(index) => Some(index < array.length()),
        _ => array.has(scope, key.into()),
    };
    if let Some(present) = present {
        rv.set_bool(present);
    }
}

fn set<'s, T: Element>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (array, key) = target_and_key(&args);
    let property = property(scope, key);
    if matches!(property, Property::Other) {
        forward(
            scope,
            &args,
            &[args.get(0), args.get(1), args.get(2), args.get(3)],
            &mut rv,
        );
    } else if let Some(written) = set_array_property::<T>(scope, array, key, property, args.get(2))
    {
        rv.set_bool(written);
    }
}

fn define_property<'s, T: Element>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (array, key) = target_and_key(&args);
    let property = property(scope, key);
    if matches!(property, Property::Other) {
        forward(
            scope,
            &args,
            &[args.get(0), args.get(1), args.get(2)],
            &mut rv,
        );
        return;
    }

    let descriptor = v8::Local::<v8::Object>::try_from(args.get(2)).expect("proxy descriptor");
    let index = matches!(property, Property::Index(_));
    for (name, required) in [
        ("get", None),
        ("set", None),
        ("configurable", Some(index)),
        ("enumerable", Some(index)),
        ("writable", Some(true)),
    ] {
        let key = v8str(scope, name);
        if descriptor.has_own_property(scope, key.into()) == Some(true)
            && !required.is_some_and(|required| {
                descriptor
                    .get(scope, key.into())
                    .is_some_and(|value| value.is_true() == required)
            })
        {
            rv.set_bool(false);
            return;
        }
    }
    let value_key = v8str(scope, "value");
    match descriptor.has_own_property(scope, value_key.into()) {
        Some(false) => rv.set_bool(true),
        Some(true) => {
            if let Some(value) = descriptor.get(scope, value_key.into())
                && let Some(written) = set_array_property::<T>(scope, array, key, property, value)
            {
                rv.set_bool(written);
            }
        }
        None => {}
    }
}

fn delete_property<'s, T: Element>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (array, key) = target_and_key(&args);
    match property(scope, key) {
        Property::Index(index) if index + 1 == array.length() => {
            if set_array_length(scope, array, index).is_some() {
                T::changed(scope, array);
                rv.set_bool(true);
            }
        }
        Property::Length | Property::Index(_) => rv.set_bool(false),
        Property::Other => {
            if let Some(deleted) = array.delete(scope, key.into()) {
                rv.set_bool(deleted);
            }
        }
    }
}

fn prevent_extensions(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_bool(false);
}

fn set_array_property<'s, T: Element>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    key: v8::Local<'s, v8::Name>,
    property: Property,
    value: v8::Local<'s, v8::Value>,
) -> Option<bool> {
    match property {
        Property::Length => {
            let length = value.uint32_value(scope)?;
            if f64::from(length) != value.number_value(scope)? {
                throw_range_error(scope, "Invalid array length");
                return None;
            }
            let previous = array.length();
            if length > previous {
                return Some(false);
            }
            if length == previous {
                return Some(true);
            }
            set_array_length(scope, array, length)?;
        }
        Property::Index(index) => {
            if index > array.length() {
                return Some(false);
            }
            let value = T::convert(scope, array, value)?;
            // A conversion can run script which shortens the list.
            if index > array.length() {
                return Some(false);
            }
            array
                .create_data_property(scope, key, value)?
                .then_some(())?;
        }
        Property::Other => unreachable!("ordinary properties use Reflect"),
    }
    T::changed(scope, array);
    Some(true)
}

fn set_array_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    length: u32,
) -> Option<()> {
    let length = v8::Integer::new_from_unsigned(scope, length);
    array
        .set(scope, v8str(scope, "length").into(), length.into())?
        .then_some(())
}
