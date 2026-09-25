use crate::util::{
    callback_data_index_value, context_host_ptr_from_context_slot, throw_type_error,
};

/// WebIDL brand check for members of a realm's own global interfaces that are
/// installed once per realm: the receiver must be that realm's global.
///
/// V8 passes the global proxy as `this` for an undefined or null receiver, and
/// a native callback runs in its own creation context, so a borrowed getter or
/// operation called on a prototype, a plain object or another realm's global
/// fails here and throws `TypeError("Illegal invocation")`.
pub(crate) fn is_current_realm_global_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    let current_context = scope.get_current_context();
    receiver.strict_equals(current_context.global(scope).into())
}

/// Recognizes a native Window receiver for WebIDL brand checks.
///
/// A retained, detached global proxy can lose both its creation context and
/// observable private slots. When one of its own methods is called, however,
/// V8 still enters that function's context. That exact current-global
/// association is enough to preserve the Window brand while the operation
/// itself subsequently reports that its LocalWindow has shut down.
pub(crate) fn is_window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    is_current_window_receiver(scope, receiver) || is_live_window_receiver(scope, receiver)
}

fn is_current_window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    let current_context = scope.get_current_context();
    receiver.strict_equals(current_context.global(scope).into())
        && context_host_ptr_from_context_slot(current_context).is_some()
        && receiver
            .get_creation_context(scope)
            .is_none_or(|context| context == current_context)
}

/// These Window members need both a brand check and an origin check.
/// The current global, including a retained detached global, satisfies
/// both. Keep brand errors ahead of access errors for borrowed calls.
pub(super) fn require_window_member_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    if let Some(allowed) = native_window_access(scope, receiver) {
        return allowed;
    }
    if !crate::web_api_interfaces::Window::is_instance(scope, receiver) {
        throw_type_error(scope, "Illegal invocation");
        return false;
    }
    !crate::native_bridge::is_cross_origin_top_window_proxy(scope, receiver)
        || deny_window_access(scope)
}

/// Apply Window access policy to the Window subtype of EventTarget receivers.
pub(crate) fn require_same_origin_event_target_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    !is_window_receiver(scope, receiver) || require_same_origin_window_receiver(scope, receiver)
}

pub(crate) fn require_same_origin_window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    if let Some(allowed) = native_window_access(scope, receiver) {
        return allowed;
    }
    // Access-only policies on fetch and popup wrappers check the proxy first.
    if crate::native_bridge::is_cross_origin_top_window_proxy(scope, receiver) {
        return deny_window_access(scope);
    }
    if crate::web_api_interfaces::Window::is_instance(scope, receiver) {
        return true;
    }
    if let Some(context) = receiver.get_creation_context(scope)
        && !receiver.strict_equals(context.global(scope).into())
        && crate::native_bridge::lightweight_popup_id_from_window(scope, receiver).is_some()
    {
        let context = scope.get_current_context();
        if crate::native_bridge::synthetic_window_context_can_access(scope, context, receiver) {
            return true;
        }
        crate::native_bridge::throw_dom_exception(
            scope,
            "SecurityError",
            18,
            "Blocked access to a cross-origin Window.",
        );
        return false;
    }
    throw_type_error(scope, "Window member called on incompatible receiver.");
    false
}

// A native global proves the Window brand. An extracted member still has
// to authorize access to its creation context before reading private slots.
// Only other wrappers need the separate Web IDL check.
fn native_window_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<bool> {
    // A retained function still identifies its own detached global proxy.
    if is_current_window_receiver(scope, receiver) {
        return Some(true);
    }
    let context = live_window_context(scope, receiver)?;
    let accessing_context = scope.get_current_context();
    Some(
        crate::native_bridge::window_contexts_allow_access(scope, accessing_context, context)
            || deny_window_access(scope),
    )
}

fn live_window_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Context>> {
    let context = receiver.get_creation_context(scope)?;
    (receiver.strict_equals(context.global(scope).into())
        && context_host_ptr_from_context_slot(context).is_some())
    .then_some(context)
}

fn deny_window_access(scope: &mut v8::PinScope<'_, '_>) -> bool {
    crate::native_bridge::throw_dom_exception(
        scope,
        "SecurityError",
        18,
        "Blocked access to a cross-origin Window.",
    );
    false
}

/// Recognizes a Window whose V8 object still exposes its live realm markers.
///
/// This is deliberately narrower than the WebIDL brand check above. Bound
/// Window accessors use the distinction to return their captured SameObject
/// fallback after V8 detaches the old global proxy. Treating the retained
/// current global as live would make `navigator`, `performance`, and similar
/// surfaces incorrectly become `undefined` after child navigation.
fn is_live_window_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    if live_window_context(scope, receiver).is_some() {
        return true;
    }
    // Native Window wrappers carry the shared WebIDL brand. Workers also use
    // the navigator cache, so that cache cannot establish Window identity.
    crate::web_api_interfaces::Window::is_instance(scope, receiver)
}

pub(in crate::context_bootstrap) fn bound_callback_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: usize,
    receiver: v8::Local<'s, v8::Object>,
    detached_fallback: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let index = callback_data_index_value(scope, index);
    v8::Array::new_with_elements(scope, &[index, receiver.into(), detached_fallback]).into()
}

pub(in crate::context_bootstrap) fn bound_callback_data_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    items: &'static [&'static str],
    context: &'static str,
) -> Option<(&'static str, Option<v8::Local<'s, v8::Value>>)> {
    let data = v8::Local::<v8::Array>::try_from(args.data()).ok();
    let index = data
        .and_then(|data| data.get_index(scope, 0))
        .and_then(|value| value.uint32_value(scope))
        .and_then(|index| usize::try_from(index).ok());
    let expected_receiver = data
        .and_then(|data| data.get_index(scope, 1))
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let live_receiver = is_live_window_receiver(scope, args.this());
    let expected_receiver =
        expected_receiver.is_some_and(|expected| args.this().strict_equals(expected.into()));
    if !live_receiver && !expected_receiver {
        throw_type_error(scope, "Window getter called on incompatible receiver.");
        return None;
    }
    let current = scope.get_current_context();
    let receiver_context = args.this().get_creation_context(scope);
    let current_is_retired = context_host_ptr_from_context_slot(current)
        .map(|host| {
            let host = unsafe { &*host };
            host.window_execution_context_identity_for_access_check(current)
                .map(|identity| !host.window_execution_context_identity_is_current(identity))
                .unwrap_or_else(|| {
                    current
                        .get_slot::<crate::native_bridge::WindowEnvironmentSettings>()
                        .is_some()
                })
        })
        .unwrap_or(true);
    let original_retired_receiver = (expected_receiver && receiver_context.is_none())
        || (live_receiver && receiver_context == Some(current) && current_is_retired);
    // The original getter can return its captured SameObject after retirement.
    // A live receiver, including a reused WindowProxy, must pass authorization
    // before any private cache read or entry into its relevant Realm.
    if !original_retired_receiver
        && !crate::native_bridge::caller_can_access_window(scope, args.this())
    {
        crate::native_bridge::throw_cross_origin_location_security_error(scope);
        return None;
    }
    let Some(item) = index.and_then(|index| items.get(index)).copied() else {
        throw_type_error(scope, &format!("Invalid callback data for {context}."));
        return None;
    };
    let detached_fallback = (!live_receiver || original_retired_receiver)
        .then(|| data.and_then(|data| data.get_index(scope, 2)))
        .flatten();
    Some((item, detached_fallback))
}
