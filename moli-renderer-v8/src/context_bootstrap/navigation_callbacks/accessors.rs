use super::super::location_runtime::document_location;
use super::*;
use crate::util::context_host_ptr_from_window_object;
use crate::webidl;

fn window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    member: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    let receiver = args.this();
    if context_host_ptr_from_window_object(scope, receiver).is_some() {
        return Some(receiver);
    }
    webidl::throw_type_error(
        scope,
        &format!("Window.{member} getter called on incompatible receiver."),
    );
    None
}

pub(in crate::context_bootstrap) fn window_history_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(receiver) = window_receiver(scope, &args, "history") else {
        return;
    };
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
    let Some(receiver) = window_receiver(scope, &args, "navigation") else {
        return;
    };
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
    let Some(receiver) = window_receiver(scope, &args, "location") else {
        return;
    };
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
    if !crate::web_api_interfaces::Document::is_instance(scope, receiver) {
        webidl::throw_type_error(
            scope,
            "Document.location getter called on incompatible receiver.",
        );
        return;
    }
    let Ok((host, document)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        return;
    };
    if !unsafe { &*host }.document_is_fully_active(document) {
        rv.set_null();
        return;
    }
    match document_location(scope, receiver) {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

pub(in crate::context_bootstrap) fn document_location_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    if !crate::web_api_interfaces::Document::is_instance(scope, receiver) {
        webidl::throw_type_error(
            scope,
            "Document.location setter called on incompatible receiver.",
        );
        return;
    }
    let Ok((host, document)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        return;
    };
    let location = unsafe { &*host }
        .document_is_fully_active(document)
        .then(|| document_location(scope, receiver))
        .flatten();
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
