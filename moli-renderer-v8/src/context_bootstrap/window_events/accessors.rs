use super::super::window_accessors::window_child_context_handle;
use super::*;
use crate::{
    document_runtime::EventTargetHandle,
    native_bridge::element::canonical_event_handler_event_type,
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
    if window_event_handler_name_from_data(scope, args.data())
        .is_some_and(|name| crate::native_bridge::element::legacy_lenient_this_event_handler(&name))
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
    let host = unsafe { &mut *host_ptr };
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, receiver)
    {
        return host.lightweight_popup_event_handler_property_value(scope, popup_id, property_name);
    }
    match window_child_context_handle(scope, receiver) {
        Some(handle) => {
            host.child_window_event_handler_property_value(scope, handle, property_name)
        }
        None => crate::native_bridge::element::resolve_window_event_handler_content_attribute(
            scope,
            host_ptr,
            canonical_event_handler_event_type(
                property_name.strip_prefix("on").unwrap_or(property_name),
            ),
        ),
        None => EventTargetHandle::Window,
    };
    let handler = v8::Local::<v8::Object>::try_from(value).ok();
    let host = unsafe { &mut *host_ptr };
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, receiver)
    {
        host.set_lightweight_popup_event_handler_property(scope, popup_id, property_name, handler);
        return;
    }
    match window_child_context_handle(scope, receiver) {
        Some(handle) => {
            let relevant_context = handler
                .and_then(|handler| handler.get_creation_context(scope))
                .unwrap_or_else(|| scope.get_current_context());
            host.set_child_window_event_handler_property(
                scope,
                handle,
                property_name,
                handler,
                relevant_context,
            );
        }
        None => host.set_registered_event_handler_property(
            scope,
            EventTargetHandle::Window,
            canonical_event_handler_event_type(
                property_name.strip_prefix("on").unwrap_or(property_name),
            ),
            handler,
        ),
    }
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
            let host = unsafe { &mut *host_ptr };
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

pub(in crate::context_bootstrap) fn window_onmessageerror_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    rv.set(
        window_event_handler_value(scope, args.this(), "onmessageerror")
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(in crate::context_bootstrap) fn window_onmessageerror_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    set_window_event_handler_value(scope, args.this(), "onmessageerror", args.get(0));
    rv.set_undefined();
}

pub(in crate::context_bootstrap) fn window_onerror_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    rv.set(
        window_event_handler_value(scope, args.this(), "onerror")
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(in crate::context_bootstrap) fn window_onerror_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    set_window_event_handler_value(scope, args.this(), "onerror", args.get(0));
    rv.set_undefined();
}

pub(in crate::context_bootstrap) fn window_onunhandledrejection_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    rv.set(
        window_event_handler_value(scope, args.this(), "onunhandledrejection")
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(in crate::context_bootstrap) fn window_onunhandledrejection_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    set_window_event_handler_value(scope, args.this(), "onunhandledrejection", args.get(0));
    rv.set_undefined();
}

pub(in crate::context_bootstrap) fn window_onrejectionhandled_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    rv.set(
        window_event_handler_value(scope, args.this(), "onrejectionhandled")
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(in crate::context_bootstrap) fn window_onrejectionhandled_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_window_receiver(scope, &args) {
        return;
    }
    set_window_event_handler_value(scope, args.this(), "onrejectionhandled", args.get(0));
    rv.set_undefined();
}
