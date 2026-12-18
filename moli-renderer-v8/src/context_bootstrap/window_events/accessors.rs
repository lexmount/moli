use super::super::window_accessors::window_child_context_handle;
use super::*;
use crate::{
    document_runtime::EventTargetHandle,
    util::{context_host_ptr_from_global_bridge, context_host_ptr_from_window_object},
    webidl,
};

fn require_window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> bool {
    if context_host_ptr_from_window_object(scope, args.this()).is_some() {
        return true;
    }
    // Only handler accessors carry a property name as callback data.
    // LegacyLenientThis leaves the return value undefined on a receiver mismatch.
    if window_event_handler_name_from_data(scope, args.data())
        .as_deref()
        .is_some_and(crate::native_bridge::element::legacy_lenient_this_event_handler)
    {
        return false;
    }
    webidl::throw_type_error(
        scope,
        "Window event handler called on incompatible receiver.",
    );
    false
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
) -> Option<(*mut PageScriptHost, EventTargetHandle)> {
    let host_ptr = context_host_ptr_from_window_object(scope, receiver)
        .or_else(|| context_host_ptr_from_global_bridge(scope))?;
    let target = match window_child_context_handle(scope, receiver) {
        Some(handle) => EventTargetHandle::ChildWindow(
            unsafe { &*host_ptr }.current_child_window_event_target(handle)?,
        ),
        None => EventTargetHandle::Window,
    };
    Some((host_ptr, target))
}

pub(in crate::context_bootstrap) fn window_event_handler_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    let Some(property_name) = window_event_handler_name_from_data(scope, args.data()) else {
        rv.set_null();
        return;
    };
    let value = window_event_target(scope, args.this()).and_then(|(host, target)| {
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
    if !require_window_receiver(scope, &args) {
        return;
    }
    if let Some(property_name) = window_event_handler_name_from_data(scope, args.data())
        && let Some(event_type) = property_name.strip_prefix("on")
        && let Some((host, target)) = window_event_target(scope, args.this())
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
    if !require_window_receiver(scope, &args) {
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
    if !require_window_receiver(scope, &args) {
        return;
    }
    match window_event_value_for_receiver(scope, args.this()) {
        Some(value) => rv.set(value),
        None => rv.set(v8::undefined(scope).into()),
    }
}

fn window_event_value_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    // Real globals keep the current event in their concrete callback realm.
    // Resolving only the Document owner would read the default world's slot
    // even when this receiver is an isolated world's Window.
    if let Some(context) = receiver.get_creation_context(scope)
        && receiver.strict_equals(context.global(scope).into())
    {
        return get_private_value(scope, receiver, WINDOW_EVENT_SLOT);
    }
    let target_event = context_host_ptr_from_window_object(scope, receiver)
        .or_else(|| context_host_ptr_from_global_bridge(scope))
        .and_then(|host_ptr| {
            let dispatch_scope = if let Some(popup_id) =
                crate::native_bridge::lightweight_popup_id_from_window(scope, receiver)
            {
                crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id)
            } else if let Some(handle) = window_child_context_handle(scope, receiver) {
                crate::native_bridge::OwnerDispatchScope::Child(handle)
            } else {
                crate::native_bridge::OwnerDispatchScope::Top
            };
            let host = unsafe { &*host_ptr };
            let owner = host.current_window_execution_context_owner(dispatch_scope)?;
            let (_, context) = host.window_execution_context(scope, owner, dispatch_scope)?;
            let global = context.global(scope);
            // An empty target Window current event is still authoritative;
            // do not fall back to the caller Window's active event.
            Some(
                get_private_value(scope, global, WINDOW_EVENT_SLOT)
                    .unwrap_or_else(|| v8::undefined(scope).into()),
            )
        });
    target_event.or_else(|| {
        let global = scope.get_current_context().global(scope);
        get_private_value(scope, global, WINDOW_EVENT_SLOT)
    })
}

pub(in crate::context_bootstrap) fn window_event_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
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
