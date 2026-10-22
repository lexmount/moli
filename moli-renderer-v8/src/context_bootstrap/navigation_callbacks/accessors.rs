use super::*;
use crate::webidl;

pub(in crate::context_bootstrap) fn window_history_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    match window_history_for_holder(scope, receiver) {
        Some(v) => rv.set(v.into()),
        None => rv.set(v8::undefined(scope).into()),
    }
}

pub(in crate::context_bootstrap) fn window_navigation_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    match window_navigation_for_holder(scope, receiver) {
        Some(v) => rv.set(v.into()),
        None => rv.set(v8::undefined(scope).into()),
    }
}

pub(in crate::context_bootstrap) fn window_location_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    let Some(value) = window_location_for_holder(scope, receiver) else {
        webidl::throw_type_error(
            scope,
            "Window.location getter called on incompatible receiver.",
        );
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::context_bootstrap) fn document_location_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    match super::super::location_runtime::document_location_value(scope, receiver) {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}

pub(in crate::context_bootstrap) fn document_location_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    let location = super::super::location_runtime::document_location_value(scope, receiver)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let Some(location) = location else {
        webidl::throw_type_error(scope, "Cannot assign href to a null Location.");
        return;
    };
    // PutForwards gets the Location first and leaves conversion, exception
    // identity and navigation to its existing href setter.
    if location.set(scope, v8str(scope, "href").into(), args.get(0)) == Some(false) {
        webidl::throw_type_error(scope, "Cannot assign href to Location.");
        return;
    }
    rv.set_undefined();
}
