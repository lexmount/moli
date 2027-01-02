use crate::types::{AddEventListenerOptionsMembers, EventListenerOptionsMembers};
use crate::{
    CallbackInterfaceArgument, Context, DomString, EventListenerOptions, UnrestrictedDouble,
    WebIdlError, legacy_optional_member, parse_dictionary_object,
};
pub use moli_v8_util::{
    is_nullish, throw_dom_exception, throw_index_size_error, throw_type_error, v8_string, v8str,
};

/// Throws a WebIDL conversion error as a JavaScript `TypeError`.
///
/// Pending exceptions are left alone because the conversion helper has already
/// rethrown the original JavaScript exception, usually from a property getter,
/// `toString`, `valueOf`, or iterator operation.
pub fn throw_error(scope: &mut v8::PinScope<'_, '_>, error: &WebIdlError) {
    if error.is_pending_exception() {
        return;
    }
    throw_type_error(scope, &error.to_string());
}

/// Reads a positional argument as an optional dictionary object.
///
/// Missing, `undefined`, and `null` arguments return `Ok(None)`. Non-object
/// values fail with a dictionary conversion error.
pub fn dictionary_arg<'s>(
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
    context: Context,
) -> Result<Option<v8::Local<'s, v8::Object>>, crate::WebIdlError> {
    if args.length() <= index {
        return Ok(None);
    }
    dictionary_value(args.get(index), context)
}

/// Converts one JavaScript value into an optional dictionary object.
pub fn dictionary_value<'s>(
    value: v8::Local<'s, v8::Value>,
    context: Context,
) -> Result<Option<v8::Local<'s, v8::Object>>, crate::WebIdlError> {
    if is_nullish(value) {
        return Ok(None);
    }
    if !value.is_object() {
        return Err(crate::WebIdlError::new(
            context,
            crate::WebIdlErrorKind::CannotConvert("dictionary"),
        ));
    }
    v8::Local::<v8::Object>::try_from(value)
        .map(Some)
        .map_err(|_| {
            crate::WebIdlError::new(context, crate::WebIdlErrorKind::CannotConvert("dictionary"))
        })
}

/// Best-effort object extraction for legacy call sites.
///
/// This helper intentionally does not report conversion errors. Prefer
/// `dictionary_arg` or derived WebIDL parsing when a native binding must throw
/// browser-compatible TypeErrors.
pub fn optional_object_arg<'s>(
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Option<v8::Local<'s, v8::Object>> {
    if args.length() <= index {
        return None;
    }
    let value = args.get(index);
    if is_nullish(value) || !value.is_object() {
        return None;
    }
    v8::Local::<v8::Object>::try_from(value).ok()
}

/// Best-effort property read for legacy call sites.
pub fn property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    property_result(scope, object, key, Context::member("", key))
        .ok()
        .flatten()
}

/// Preserve the author's exception value and stop conversion on termination.
/// Both cases must suppress the conversion fallback TypeError.
pub(super) fn convert_js_result<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    context: Context,
    result: moli_v8_util::js::JsResult<'s, T>,
) -> Result<T, WebIdlError> {
    result.map_err(|failure| {
        failure.propagate(scope);
        WebIdlError::pending_exception(context)
    })
}

/// Reads a named property while preserving JavaScript getter exceptions.
///
/// The returned `None` means V8 did not provide a value and no exception was
/// caught. If a getter throws, the original exception is rethrown and surfaced as
/// `WebIdlError::pending_exception(context)`.
pub fn property_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
    context: Context,
) -> Result<Option<v8::Local<'s, v8::Value>>, WebIdlError> {
    let key = v8str(scope, key);
    let result = moli_v8_util::js::get(scope, object, key.into());
    convert_js_result(scope, context, result)
}

/// Reads a symbol-named property while preserving JavaScript getter exceptions.
pub fn symbol_property_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Symbol>,
    context: Context,
) -> Result<Option<v8::Local<'s, v8::Value>>, WebIdlError> {
    let result = moli_v8_util::js::get(scope, object, key.into());
    convert_js_result(scope, context, result)
}

/// Best-effort property read that filters out `null` and `undefined`.
pub fn property_non_nullish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    property(scope, object, key).filter(|value| !is_nullish(*value))
}

/// Best-effort property read that filters out only `undefined`.
pub fn property_non_undefined<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    property(scope, object, key).filter(|value| !value.is_undefined())
}

/// Legacy optional DOMString property helper.
pub fn optional_string_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
) -> Option<String> {
    legacy_optional_member::<DomString>(scope, object, key, Context::member("", key))
        .ok()
        .flatten()
        .map(Into::into)
}

/// Legacy optional unrestricted-number property helper.
pub fn optional_number_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
) -> Option<f64> {
    legacy_optional_member::<UnrestrictedDouble>(scope, object, key, Context::member("", key))
        .ok()
        .flatten()
        .map(Into::into)
}

/// Capture the callback before converting an options dictionary. A duplicate
/// two-argument registration only needs object identity.
#[inline]
pub fn add_event_listener_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Option<CallbackInterfaceArgument<'s>>, WebIdlError> {
    let value = args.get(index);
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let context = Context::argument("EventTarget.addEventListener", 2);
    let object = crate::convert::callback_interface_object(value, context)?;
    let callback = CallbackInterfaceArgument::Identity(object);
    Ok(Some(if args.length() == index + 1 {
        callback
    } else {
        CallbackInterfaceArgument::Captured(callback.resolve(scope))
    }))
}

/// Removal compares the original JS object without capturing either realm.
#[inline]
pub fn remove_event_listener_callback<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Option<v8::Local<'s, v8::Object>>, WebIdlError> {
    let value = args.get(index);
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let context = Context::argument("EventTarget.removeEventListener", 2);
    crate::convert::callback_interface_object(value, context).map(Some)
}

/// Converts `(AddEventListenerOptions or boolean)` through `passive`.
///
/// The caller must convert the platform-specific `signal` member next, before
/// changing the listener list. Getter exceptions stop conversion immediately.
pub fn add_event_listener_options_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<EventListenerOptions, WebIdlError> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Ok(EventListenerOptions {
            capture: value.boolean_value(scope),
            ..EventListenerOptions::default()
        });
    };
    let parsed = parse_dictionary_object::<AddEventListenerOptionsMembers>(scope, object)?;
    Ok(EventListenerOptions {
        capture: parsed.capture,
        once: parsed.once,
        passive: parsed.passive,
    })
}

/// Converts removeEventListener's `(EventListenerOptions or boolean)` argument.
/// Only `capture` belongs to this dictionary; no registration-only getters run.
pub fn event_listener_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<EventListenerOptions, WebIdlError> {
    if args.length() <= index {
        return Ok(EventListenerOptions::default());
    }
    event_listener_options_value(scope, args.get(index))
}

pub fn event_listener_options_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<EventListenerOptions, WebIdlError> {
    let capture = if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
        parse_dictionary_object::<EventListenerOptionsMembers>(scope, object)?.capture
    } else {
        value.boolean_value(scope)
    };
    Ok(EventListenerOptions {
        capture,
        ..EventListenerOptions::default()
    })
}
