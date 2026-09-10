use super::*;
use crate::native_bridge::OwnerDispatchScope;
use crate::util::get_private_value;
use crate::webidl;

pub(super) fn window_hidden_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(value) =
        get_private_value(scope, receiver, slot).filter(|value| !value.is_undefined())
    {
        return Some(value);
    }
    if window_slot_uses_legacy_hidden_fallback(slot)
        && let Some(value) =
            object_own_hidden_value(scope, receiver, slot).filter(|value| !value.is_undefined())
    {
        return Some(value);
    }
    None
}

fn window_slot_uses_legacy_hidden_fallback(slot: &str) -> bool {
    matches!(slot, WINDOW_CUSTOM_ELEMENTS_SLOT | WINDOW_PERFORMANCE_SLOT)
}

pub(in crate::context_bootstrap) fn window_child_context_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    let global = scope.get_current_context().global(scope);
    let receiver_is_current_global = receiver.strict_equals(global.into());
    let marked_handle = if receiver_is_current_global {
        get_private_value(scope, global, WINDOW_CHILD_CONTEXT_HANDLE_SLOT)
    } else {
        get_private_value(scope, receiver, WINDOW_CHILD_CONTEXT_HANDLE_SLOT)
    }
    .and_then(|value| super::super::navigation_window::dom_handle_from_marker_value(scope, value));
    if marked_handle.is_some() {
        return marked_handle;
    }
    // A callback can run promise reactions from another realm before its
    // legacy dispatch marker is restored. The holder's native realm remains
    // authoritative for WindowProperties, including a top-level holder.
    if let Some(context) = receiver.get_creation_context(scope)
        && let Some(host_ptr) = context_host_ptr_from_context_slot(context)
        && let Some(identity) =
            unsafe { &*host_ptr }.window_execution_context_identity_for_access_check(context)
    {
        return unsafe { &*host_ptr }
            .window_execution_context_identity_is_current(identity)
            .then(|| identity.dispatch_scope().child_window())
            .flatten();
    }
    if let Some(handle) = crate::native_bridge::active_child_window_handle(scope) {
        if receiver_is_current_global {
            return Some(handle);
        }
        let current_context = scope.get_current_context();
        let receiver_context = receiver.get_creation_context(scope);
        if receiver_context == Some(current_context)
            && crate::native_bridge::lightweight_popup_id_from_window(scope, receiver).is_none()
            && crate::native_bridge::cross_origin_lightweight_popup_id(scope, receiver).is_none()
        {
            // V8 can invoke a Window accessor with the current realm's
            // WindowProperties/proxy holder as `this` rather than the global
            // proxy itself. Its creation context is still the exact current
            // realm. The explicit owner-dispatch marker disambiguates that
            // holder from a Window borrowed from another realm.
            return Some(handle);
        }
        let host_ptr = window_host_ptr(scope, receiver);
        let live_window_matches = host_ptr.is_some_and(|host_ptr| {
            unsafe { &*host_ptr }
                .existing_child_browsing_context_window_wrapper(scope, handle)
                .is_some_and(|window| receiver.strict_equals(window.into()))
        });
        if live_window_matches {
            return Some(handle);
        }
    }

    None
}

pub(in crate::context_bootstrap) fn window_document_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    host: &PageScriptHost,
) -> Option<crate::document_runtime::DomHandle> {
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, receiver)
    {
        return host.lightweight_popup_document_handle(popup_id);
    }
    match window_current_dispatch_scope(scope, receiver, host)? {
        crate::native_bridge::OwnerDispatchScope::Top => Some(host.document_handle()),
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            host.child_browsing_context_document_handle(handle)
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            host.lightweight_popup_document_handle(popup_id)
        }
    }
}

pub(crate) fn window_host_ptr(
    scope: &mut v8::PinScope<'_, '_>,
    receiver: v8::Local<'_, v8::Object>,
) -> Option<*mut PageScriptHost> {
    // A borrowed or cross-origin accessor executes in another realm. Resolve
    // its receiver's native owner before consulting legacy or ambient bridges.
    receiver
        .get_creation_context(scope)
        .and_then(context_host_ptr_from_context_slot)
        .or_else(|| context_host_ptr_from_window_object(scope, receiver))
        .or_else(|| context_host_ptr_from_global_bridge(scope))
}

pub(in crate::context_bootstrap) fn window_current_dispatch_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    host: &PageScriptHost,
) -> Option<OwnerDispatchScope> {
    // The receiver's concrete realm identifies its LocalWindow. An iframe
    // element's marker survives removal and can belong to a replacement Window.
    let context = receiver.get_creation_context(scope)?;
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    host.window_execution_context_identity_is_current(identity)
        .then(|| identity.dispatch_scope())
}

pub(in crate::context_bootstrap) fn window_current_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, crate::document_runtime::DomHandle)> {
    let ptr = window_host_ptr(scope, window)?;
    let host = unsafe { &*ptr };
    let owner = window_current_dispatch_scope(scope, window, host)?;

    host.window_document_handle_for_dispatch_scope(owner)
        .map(|document| (ptr, document))
}

pub(in crate::context_bootstrap) fn realtime_scroll_root<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, crate::document_runtime::DomHandle)> {
    let (ptr, document) = window_current_document(scope, window)?;
    let host = unsafe { &*ptr };
    if !host.layout_policy().is_realtime() {
        return None;
    }

    let root = host
        .dom_host()
        .dom()
        .document_element_handle_for_document(document)?;
    Some((ptr, root))
}

// Realtime layout can clamp the viewport without entering V8. All worlds
// read the same offset as the scrolling element, including during input.
pub(crate) fn window_scroll_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> (f64, f64) {
    if let Some((ptr, root)) = realtime_scroll_root(scope, window) {
        return unsafe { &*ptr }.scroll_position(root);
    }
    let mut read = |slot| {
        get_private_value(scope, window, slot)
            .and_then(|value| value.number_value(scope))
            .filter(|value| value.is_finite())
            .unwrap_or(0.)
    };
    (read(WINDOW_SCROLL_X_SLOT), read(WINDOW_SCROLL_Y_SLOT))
}

pub(in crate::context_bootstrap) fn observable_window_scroll_axis<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> f64 {
    if let Some((ptr, root)) = realtime_scroll_root(scope, window) {
        let (x, y) = unsafe { &*ptr }.observable_scroll_position(scope, root);
        return if slot == WINDOW_SCROLL_X_SLOT { x } else { y };
    }
    window_hidden_value(scope, window, slot)
        .and_then(|value| value.number_value(scope))
        .unwrap_or_default()
}

pub(super) fn window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let receiver = args.this();
    if super::super::window_receiver::is_window_receiver(scope, receiver) {
        return Some(receiver);
    }
    webidl::throw_type_error(scope, "Window getter called on incompatible receiver.");
    None
}

pub(in crate::context_bootstrap) fn window_has_discarded_child_browsing_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(handle) = window_child_context_handle(scope, receiver) else {
        return false;
    };
    child_window_is_discarded(scope, receiver, handle)
}

pub(in crate::context_bootstrap) fn child_window_is_discarded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    handle: crate::document_runtime::DomHandle,
) -> bool {
    let Some(host_ptr) = window_host_ptr(scope, receiver) else {
        return true;
    };
    let host = unsafe { &*host_ptr };
    // Container removal disconnects the DOM node before its unload callbacks.
    // The captured LocalWindow remains current until those callbacks finish;
    // checking its identity also keeps reattachment from reviving an old realm.
    window_current_dispatch_scope(scope, receiver, host)
        .is_none_or(|owner| owner != OwnerDispatchScope::Child(handle))
}

pub(super) fn window_is_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, receiver)
        .or_else(|| crate::native_bridge::cross_origin_lightweight_popup_id(scope, receiver))
    {
        return window_host_ptr(scope, receiver)
            .is_none_or(|host| !unsafe { &*host }.lightweight_popup_is_open(popup_id));
    }
    if let Some(handle) = window_child_context_handle(scope, receiver) {
        return child_window_is_discarded(scope, receiver, handle);
    }
    receiver
        .get_creation_context(scope)
        .and_then(context_host_ptr_from_context_slot)
        .is_none_or(|host| unsafe { &*host }.browsing_context_is_closed())
}
