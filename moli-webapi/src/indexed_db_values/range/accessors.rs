use super::*;
use moli_v8_util::{get_private_value, set_private_value};
use moli_webapi_declare::WebApiInstance;

pub fn idb_key_range_lower_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    bound_getter(scope, instance.target(), LOWER, rv);
}

pub fn idb_key_range_upper_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    bound_getter(scope, instance.target(), UPPER, rv);
}

fn bound_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    slot: &str,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let cache = if slot == LOWER {
        LOWER_VALUE
    } else {
        UPPER_VALUE
    };
    if let Some(value) = get_private_value(scope, range, cache) {
        rv.set(value);
        return;
    }
    // Keep the immutable query snapshot separate from the cached mutable value.
    // First access creates the public value in the getter's realm; later reads
    // return that same value without changing the range used by queries.
    if let Some(value) = get_private_value(scope, range, slot)
        && let Ok(Some(key)) = parse_idb_key(scope, value)
    {
        let value = key_to_js_value(scope, &key);
        set_private_value(scope, range, cache, value);
        rv.set(value);
    }
}

pub fn idb_key_range_lower_open_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), LOWER_OPEN) {
        rv.set(value);
    }
}

pub fn idb_key_range_upper_open_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), UPPER_OPEN) {
        rv.set(value);
    }
}
