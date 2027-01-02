use super::super::window_accessors::window_child_context_handle;
use super::*;
use crate::{
    document_runtime::EventTargetHandle, util::context_host_ptr_from_window_object, webidl,
};

// Do not look up the Window host again after checking the receiver. The
// callers below only decode native callback data before using this pointer.
fn require_window_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<*mut PageScriptHost> {
    if let Some(host) = context_host_ptr_from_window_object(scope, args.this()) {
        return Some(host);
    }
    webidl::throw_type_error(
        scope,
        "Window event handler called on incompatible receiver.",
    );
    None
}

fn window_event_handler_name_from_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> Option<String> {
    v8::Local::<v8::String>::try_from(data)
        .ok()
        .map(|name| name.to_rust_string_lossy(scope))
}

fn window_event_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    host: *mut PageScriptHost,
) -> Option<EventTargetHandle> {
    match window_child_context_handle(scope, receiver) {
        Some(handle) => unsafe { &*host }
            .current_child_window_event_target(handle)
            .map(EventTargetHandle::ChildWindow),
        None => Some(EventTargetHandle::Window),
    }
}

pub(in crate::context_bootstrap) fn window_event_handler_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host) = require_window_host(scope, &args) else {
        return;
    };
    let Some(property_name) = window_event_handler_name_from_data(scope, args.data()) else {
        rv.set_null();
        return;
    };
    let value = window_event_target(scope, args.this(), host).and_then(|target| {
        crate::native_bridge::element::event_handler_value(
            scope,
            host,
            target,
            property_name.strip_prefix("on")?,
        )
    });
    rv.set(value.unwrap_or_else(|| v8::null(scope).into()));
}

pub(in crate::context_bootstrap) fn window_event_handler_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host) = require_window_host(scope, &args) else {
        return;
    };
    if let Some(property_name) = window_event_handler_name_from_data(scope, args.data())
        && let Some(event_type) = property_name.strip_prefix("on")
        && let Some(target) = window_event_target(scope, args.this(), host)
    {
        let handler = v8::Local::<v8::Function>::try_from(args.get(0)).ok();
        unsafe { &mut *host }
            .set_registered_event_handler_property(scope, target, event_type, handler);
    }
    rv.set_undefined();
}

pub(in crate::context_bootstrap) fn window_console_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if require_window_host(scope, &args).is_none() {
        return;
    }
    let global = scope.get_current_context().global(scope);
    match get_private_value(scope, global, WINDOW_CONSOLE_SLOT)
        .filter(|value| !value.is_undefined())
    {
        Some(value) => rv.set(value),
        None => rv.set_null(),
    }
}

pub(in crate::context_bootstrap) fn window_event_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host) = require_window_host(scope, &args) else {
        return;
    };
    match window_event_value_for_receiver(scope, args.this(), host) {
        Some(value) => rv.set(value),
        None => rv.set(v8::undefined(scope).into()),
    }
}

fn window_event_value_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    host: *mut PageScriptHost,
) -> Option<v8::Local<'s, v8::Value>> {
    // Real globals keep the current event in their concrete callback realm.
    // Resolving only the Document owner would read the default world's slot
    // even when this receiver is an isolated world's Window.
    if let Some(context) = receiver.get_creation_context(scope)
        && receiver.strict_equals(context.global(scope).into())
    {
        return get_private_value(scope, receiver, WINDOW_EVENT_SLOT);
    }
    let dispatch =
        if let Some(id) = crate::native_bridge::lightweight_popup_id_from_window(scope, receiver) {
            // A lightweight popup can share the opener's V8 context. Only its
            // own active execution scope can expose that context's current event.
            if crate::native_bridge::active_lightweight_popup_id(scope) != Some(id) {
                return None;
            }
            crate::native_bridge::OwnerDispatchScope::LightweightPopup(id)
        } else if let Some(handle) = window_child_context_handle(scope, receiver) {
            crate::native_bridge::OwnerDispatchScope::Child(handle)
        } else {
            crate::native_bridge::OwnerDispatchScope::Top
        };
    let host = unsafe { &*host };
    // Select the context before reading the slot. An empty event in the
    // target Window must never expose an active event in the caller.
    let context = host
        .current_window_execution_context_owner(dispatch)
        .and_then(|owner| host.window_execution_context(scope, owner, dispatch))
        .map(|(_, context)| context)
        .unwrap_or_else(|| scope.get_current_context());
    let global = context.global(scope);
    get_private_value(scope, global, WINDOW_EVENT_SLOT)
}

pub(in crate::context_bootstrap) fn window_event_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if require_window_host(scope, &args).is_none() {
        return;
    }
    super::super::runtime_state::define_replaceable_window_property(
        scope,
        args.this(),
        "event",
        args.get(0),
    );
    rv.set_undefined();
}
