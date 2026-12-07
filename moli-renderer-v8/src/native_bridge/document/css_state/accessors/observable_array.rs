use super::{
    ADOPTED_STYLE_SHEETS_SLOT, AdoptedStyleSheetsArrayOwner, adopted_style_sheets_array_owner,
    adopted_style_sheets_owner_document, set_adopted_style_sheets_array_owner,
    sync_adopted_style_sheets_array_owner, validate_adopted_style_sheet_value,
};
use crate::{
    native_bridge::node::node_backing_object,
    util::{
        call_script_visible_function, context_host_ptr_from_global_bridge, get_private_value,
        private_key, set_private_value, throw_range_error, v8str,
    },
};
use moli_webapi_declare::WebApiObject;

const PROXY_SLOT: &str = "__moliAdoptedStyleSheetsArrayProxy";
const REFLECT_METHODS_SLOT: &str = "__moliAdoptedStyleSheetsReflectMethods";

pub(crate) fn install_adopted_style_sheets_array_primordials(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<()> {
    let global = scope.get_current_context().global(scope);
    if get_private_value(scope, global, REFLECT_METHODS_SLOT).is_some() {
        return Some(());
    }

    let reflect = global.get(scope, v8str(scope, "Reflect").into())?;
    let reflect = v8::Local::<v8::Object>::try_from(reflect).ok()?;
    let get = reflect.get(scope, v8str(scope, "get").into())?;
    let set = reflect.get(scope, v8str(scope, "set").into())?;
    let define_property = reflect.get(scope, v8str(scope, "defineProperty").into())?;
    let methods = v8::Array::new_with_elements(scope, &[get, set, define_property]);
    let key = private_key(scope, REFLECT_METHODS_SLOT)?;
    global
        .set_private(scope, key, methods.into())?
        .then_some(())
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ObservableArrayHandler<'s> {
    #[webapi(prototype, value = v8::null(scope))]
    prototype: (),
    reflect_get: v8::Local<'s, v8::Function>,
    reflect_set: v8::Local<'s, v8::Function>,
    reflect_define: v8::Local<'s, v8::Function>,
    #[webapi(method, callback = get, length = 3, data = self.reflect_get)]
    get: (),
    #[webapi(method, callback = has, length = 2)]
    has: (),
    #[webapi(method, callback = set, length = 4, data = self.reflect_set)]
    set: (),
    #[webapi(method, name = "defineProperty", callback = define_property, length = 3, data = self.reflect_define)]
    define_property: (),
    #[webapi(method, name = "deleteProperty", callback = delete_property, length = 2)]
    delete_property: (),
    #[webapi(method, name = "preventExtensions", callback = prevent_extensions)]
    prevent_extensions: (),
}

pub(in crate::native_bridge) fn get_or_create_adopted_style_sheets_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    owner: AdoptedStyleSheetsArrayOwner,
) -> Option<v8::Local<'s, v8::Array>> {
    let holder = node_backing_object(scope, holder)?;
    if let Some(array) = get_private_value(scope, holder, ADOPTED_STYLE_SHEETS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        return Some(array);
    }

    let context = holder.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    let methods = get_private_value(scope, global, REFLECT_METHODS_SLOT)?;
    let methods = v8::Local::<v8::Array>::try_from(methods).ok()?;
    let handler = ObservableArrayHandler::new(
        v8::Local::<v8::Function>::try_from(methods.get_index(scope, 0)?).ok()?,
        v8::Local::<v8::Function>::try_from(methods.get_index(scope, 1)?).ok()?,
        v8::Local::<v8::Function>::try_from(methods.get_index(scope, 2)?).ok()?,
    )
    .bind(scope)
    .ok()?;
    // Keep dense indexed entries on the target so ownKeys and property
    // descriptors use the ordinary Array implementation.
    let array = v8::Array::new(scope, 0);
    let proxy = v8::Proxy::new(scope, array.into(), handler)?;
    set_adopted_style_sheets_array_owner(scope, array, owner);
    set_private_value(scope, array.into(), PROXY_SLOT, proxy.into());
    set_private_value(scope, holder, ADOPTED_STYLE_SHEETS_SLOT, array.into());
    Some(array)
}

pub(in crate::native_bridge) fn adopted_style_sheets_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Value>> {
    get_private_value(scope, array.into(), PROXY_SLOT)
}

pub(in crate::native_bridge) fn replace_adopted_style_sheets_array_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    values: &[v8::Local<'s, v8::Value>],
) -> Option<()> {
    set_array_length(scope, array, 0)?;
    for (index, &value) in values.iter().enumerate() {
        let key = v8::String::new(scope, &index.to_string())?;
        array
            .create_data_property(scope, key.into(), value)?
            .then_some(())?;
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
    let key = key.to_rust_string_lossy(scope);
    if key == "length" {
        return Property::Length;
    }
    match key.parse::<u32>() {
        Ok(index) if index != u32::MAX && index.to_string() == key => Property::Index(index),
        _ => Property::Other,
    }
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
        "adoptedStyleSheets array property access",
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
    if let Property::Index(index) = property(scope, key) {
        if index < array.length()
            && let Some(value) = array.get_index(scope, index)
        {
            rv.set(value);
        }
        return;
    }
    forward(
        scope,
        &args,
        &[args.get(0), args.get(1), args.get(2)],
        &mut rv,
    );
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

fn set<'s>(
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
    } else if let Some(written) = set_array_property(scope, array, key, property, args.get(2)) {
        rv.set_bool(written);
    }
}

fn define_property<'s>(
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
                && let Some(written) = set_array_property(scope, array, key, property, value)
            {
                rv.set_bool(written);
            }
        }
        None => {}
    }
}

fn delete_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (array, key) = target_and_key(&args);
    match property(scope, key) {
        Property::Index(index) if index + 1 == array.length() => {
            if set_array_length(scope, array, index).is_some() {
                sync_adopted_style_sheets_array_owner(scope, array.into());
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

fn set_array_property<'s>(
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
            let target_document =
                adopted_style_sheets_array_owner(scope, array.into()).and_then(|owner| {
                    let host = context_host_ptr_from_global_bridge(scope)?;
                    adopted_style_sheets_owner_document(unsafe { &*host }, owner)
                });
            if !validate_adopted_style_sheet_value(scope, value, target_document) {
                return None;
            }
            array
                .create_data_property(scope, key, value)?
                .then_some(())?;
        }
        Property::Other => unreachable!("ordinary properties use Reflect"),
    }
    sync_adopted_style_sheets_array_owner(scope, array.into());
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
