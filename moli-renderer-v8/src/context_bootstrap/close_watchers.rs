use super::{
    dispatch_simple_event_target_event, ensure_intrinsic_interface_prototype,
    events::initialize_event_object, initialize_simple_event_target, mark_event_trusted,
    simple_object_event_set_handler, throw_dom_exception_value,
};
#[cfg(feature = "devtools")]
use crate::native_bridge::{PageScriptHost, RegisteredCloseWatcher};
use crate::{
    abort_signal_route::ResolvedAbortSignal,
    native_bridge::{OwnerDispatchScope, WindowExecutionContextIdentity},
    util::{
        context_host_ptr_from_context_slot, get_private_value, set_private_value, throw_type_error,
    },
    web_api_interfaces, webidl,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

const REALM_ANCHOR_SLOT: &str = "__moliCloseWatcherRealmAnchor";
const ACTIVE_SLOT: &str = "__moliCloseWatcherActive";
const RUNNING_CANCEL_SLOT: &str = "__moliCloseWatcherRunningCancel";
const ONCANCEL_SLOT: &str = "__moliCloseWatcherOncancel";
const ONCLOSE_SLOT: &str = "__moliCloseWatcherOnclose";
const SIGNAL_SLOT: &str = "__moliCloseWatcherSignal";
const ABORT_ALGORITHM_SLOT: &str = "__moliCloseWatcherAbortAlgorithm";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CloseWatcher)]
struct CloseWatcherObjectDeclaration<'scope> {
    #[webapi(slot = REALM_ANCHOR_SLOT)]
    realm_anchor: v8::Local<'scope, v8::Object>,
    #[webapi(slot = ACTIVE_SLOT, init = true)]
    active: (),
    #[webapi(slot = RUNNING_CANCEL_SLOT, init = false)]
    running_cancel: (),
    #[webapi(slot = ONCANCEL_SLOT, init = "null")]
    oncancel: (),
    #[webapi(slot = ONCLOSE_SLOT, init = "null")]
    onclose: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CloseWatcher, enumerable)]
struct CloseWatcherPrototypeDeclaration {
    #[webapi(accessor_property, getter = oncancel_getter, setter = oncancel_setter)]
    oncancel: (),
    #[webapi(accessor_property, getter = onclose_getter, setter = onclose_setter)]
    onclose: (),
    #[webapi(method, length = 0, callback = close_callback)]
    close: (),
    #[webapi(method, length = 0, callback = destroy_callback)]
    destroy: (),
    #[webapi(method, length = 0, callback = request_close_callback)]
    request_close: (),
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "CloseWatcherOptions")]
struct CloseWatcherOptions<'s> {
    #[webidl(converter = "raw")]
    signal: Option<v8::Local<'s, v8::Value>>,
}

pub(in crate::context_bootstrap) fn install_close_watcher_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    let prototype = template.prototype_template(scope);
    CloseWatcherPrototypeDeclaration::initialize_prototype_template(scope, prototype);
}

pub(in crate::context_bootstrap) fn close_watcher_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'CloseWatcher': Please use the 'new' operator.",
        );
        return;
    }
    let options = match webidl::parse_dictionary::<CloseWatcherOptions<'s>>(
        scope,
        args.get(0),
        webidl::Context::argument("CloseWatcher", 1),
    ) {
        Ok(options) => options.unwrap_or_default(),
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let signal = if let Some(value) = options.signal {
        let Some(signal) = v8::Local::<v8::Object>::try_from(value)
            .ok()
            .and_then(|signal| ResolvedAbortSignal::resolve(scope, signal))
        else {
            throw_type_error(scope, "CloseWatcherOptions.signal must be an AbortSignal.");
            return;
        };
        Some(signal)
    } else {
        None
    };
    let context = scope.get_current_context();
    if !context_is_fully_active(context) {
        throw_dom_exception_value(
            scope,
            "The associated Document is not fully active.",
            "InvalidStateError",
        );
        return;
    }
    // Unlike a WindowProxy, this object's creation context cannot change when
    // navigation reuses the browsing context's public Window identity.
    let realm_anchor = v8::Object::new(scope);
    let watcher = args.this();
    if CloseWatcherObjectDeclaration::new(realm_anchor)
        .initialize(scope, watcher)
        .is_err()
    {
        return;
    }
    initialize_simple_event_target(scope, watcher);
    if signal
        .as_ref()
        .is_some_and(|signal| signal.is_aborted(scope))
    {
        destroy(scope, watcher);
        rv.set(watcher.into());
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_context_slot(context) else {
        return;
    };
    let Some(identity) =
        unsafe { &*host_ptr }.window_execution_context_identity_for_access_check(context)
    else {
        return;
    };
    unsafe { &mut *host_ptr }.register_close_watcher(scope, identity, watcher);
    if let Some(signal) = signal
        && let Some(algorithm) = v8::Function::builder(abort_callback)
            .data(watcher.into())
            .build(scope)
    {
        set_private_value(scope, watcher, SIGNAL_SLOT, signal.value().into());
        set_private_value(scope, watcher, ABORT_ALGORITHM_SLOT, algorithm.into());
        signal.register_algorithm(scope, algorithm);
    }
    rv.set(watcher.into());
}

fn context_is_fully_active(context: v8::Local<'_, v8::Context>) -> bool {
    let Some(host_ptr) = context_host_ptr_from_context_slot(context) else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    let Some(identity) = host.window_execution_context_identity_for_access_check(context) else {
        return false;
    };
    if !host.window_execution_context_identity_is_current(identity) {
        return false;
    }
    match identity.dispatch_scope() {
        OwnerDispatchScope::Top => true,
        OwnerDispatchScope::Child(handle) => host.child_browsing_context_is_live(handle),
        OwnerDispatchScope::LightweightPopup(id) => host.lightweight_popup_is_open(id),
    }
}

fn flag<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    watcher: v8::Local<'s, v8::Object>,
    slot: &str,
) -> bool {
    get_private_value(scope, watcher, slot).is_some_and(|value| value.is_true())
}

fn watcher_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    watcher: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Context>> {
    get_private_value(scope, watcher, REALM_ANCHOR_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .and_then(|anchor| anchor.get_creation_context(scope))
}

fn is_active<'s>(scope: &mut v8::PinScope<'s, '_>, watcher: v8::Local<'s, v8::Object>) -> bool {
    flag(scope, watcher, ACTIVE_SLOT)
        && watcher_context(scope, watcher).is_some_and(context_is_fully_active)
}

fn watcher_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    watcher: v8::Local<'s, v8::Object>,
) -> Option<WindowExecutionContextIdentity> {
    let context = watcher_context(scope, watcher)?;
    let host_ptr = context_host_ptr_from_context_slot(context)?;
    unsafe { &*host_ptr }.window_execution_context_identity_for_access_check(context)
}

fn destroy<'s>(scope: &mut v8::PinScope<'s, '_>, watcher: v8::Local<'s, v8::Object>) {
    if !flag(scope, watcher, ACTIVE_SLOT) {
        return;
    }
    set_private_value(
        scope,
        watcher,
        ACTIVE_SLOT,
        v8::Boolean::new(scope, false).into(),
    );
    if let Some(identity) = watcher_identity(scope, watcher)
        && let Some(context) = watcher_context(scope, watcher)
        && let Some(host_ptr) = context_host_ptr_from_context_slot(context)
    {
        unsafe { &mut *host_ptr }.remove_close_watcher(scope, identity.owner(), watcher);
    }
    let signal = get_private_value(scope, watcher, SIGNAL_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .and_then(|signal| ResolvedAbortSignal::resolve(scope, signal));
    let algorithm = get_private_value(scope, watcher, ABORT_ALGORITHM_SLOT)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok());
    set_private_value(scope, watcher, SIGNAL_SLOT, v8::undefined(scope).into());
    set_private_value(
        scope,
        watcher,
        ABORT_ALGORITHM_SLOT,
        v8::undefined(scope).into(),
    );
    if let (Some(signal), Some(algorithm)) = (signal, algorithm) {
        signal.unregister_algorithm(scope, algorithm);
    }
}

fn fire_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    watcher: v8::Local<'s, v8::Object>,
    event_type: &str,
    cancelable: bool,
) -> bool {
    let Some(context) = watcher_context(scope, watcher) else {
        return true;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Ok(prototype) = ensure_intrinsic_interface_prototype(scope, "Event") else {
        return true;
    };
    let event = v8::Object::new(scope);
    let _ = event.set_prototype(scope, prototype.into());
    initialize_event_object(scope, event, event_type, false, cancelable);
    mark_event_trusted(scope, event);
    dispatch_simple_event_target_event(scope, watcher, event_type, event)
}

fn close<'s>(scope: &mut v8::PinScope<'s, '_>, watcher: v8::Local<'s, v8::Object>) {
    if !is_active(scope, watcher) {
        return;
    }
    // Deactivate before firing close: a close handler may invoke any method.
    destroy(scope, watcher);
    fire_event(scope, watcher, "close", false);
}

fn request_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let watcher = args.this();
    request_close(scope, watcher, false);
}

fn request_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    watcher: v8::Local<'s, v8::Object>,
    require_history_activation: bool,
) -> bool {
    if !is_active(scope, watcher) || flag(scope, watcher, RUNNING_CANCEL_SLOT) {
        return true;
    }
    let Some(identity) = watcher_identity(scope, watcher) else {
        return true;
    };
    let Some(context) = watcher_context(scope, watcher) else {
        return true;
    };
    let Some(host_ptr) = context_host_ptr_from_context_slot(context) else {
        return true;
    };
    let cancelable = !require_history_activation
        || unsafe { &*host_ptr }.close_watcher_can_prevent_close(identity.owner());
    set_private_value(
        scope,
        watcher,
        RUNNING_CANCEL_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    let should_close = fire_event(scope, watcher, "cancel", cancelable);
    set_private_value(
        scope,
        watcher,
        RUNNING_CANCEL_SLOT,
        v8::Boolean::new(scope, false).into(),
    );
    if should_close {
        close(scope, watcher);
    } else if context_is_fully_active(context) {
        unsafe { &mut *host_ptr }
            .consume_close_watcher_history_activation(identity.dispatch_scope());
    }
    should_close
}

#[cfg(feature = "devtools")]
pub(crate) fn process_close_watchers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Context>,
) -> bool {
    if !context_is_fully_active(context) {
        return false;
    }
    let Some(host_ptr) = context_host_ptr_from_context_slot(context) else {
        return false;
    };
    let Some(identity) =
        unsafe { &*host_ptr }.window_execution_context_identity_for_access_check(context)
    else {
        return false;
    };
    unsafe { &mut *host_ptr }
        .synchronize_dialog_close_watchers(identity.dispatch_scope(), identity.owner());
    // Snapshot only the last group before invoking script. A listener may
    // destroy other watchers, create new groups, or retire this Window.
    let watchers = unsafe { &*host_ptr }.close_watchers_to_process(identity.owner());
    let mut processed = false;
    for watcher in watchers {
        match watcher.as_ref() {
            RegisteredCloseWatcher::Script { object, .. } => {
                let object = v8::Local::new(scope, object);
                processed |= is_active(scope, object);
                if !request_close(scope, object, true) {
                    break;
                }
            }
            RegisteredCloseWatcher::Popover { document, element } => {
                // A previous callback can hide and reopen the same element.
                // Only the registration in this snapshot can receive the request.
                if unsafe { &mut *host_ptr }.take_popover_close_watcher(identity.owner(), &watcher)
                {
                    processed = true;
                    PageScriptHost::close_popover_from_close_watcher(
                        scope, host_ptr, *document, *element,
                    );
                }
            }
            RegisteredCloseWatcher::Dialog(opening) => {
                let cancelable =
                    unsafe { &*host_ptr }.close_watcher_can_prevent_close(identity.owner());
                if let Some(should_proceed) =
                    crate::native_bridge::element::request_close_dialog_from_close_watcher(
                        scope, host_ptr, *opening, cancelable,
                    )
                {
                    processed = true;
                    if !should_proceed {
                        break;
                    }
                }
            }
        }
    }
    unsafe { &mut *host_ptr }.finish_close_watcher_processing(identity.owner());
    processed
}

fn close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    close(scope, args.this());
}

fn destroy_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    destroy(scope, args.this());
}

fn abort_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Ok(watcher) = v8::Local::<v8::Object>::try_from(args.data()) {
        destroy(scope, watcher);
    }
}

fn get_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    slot: &str,
) {
    rv.set(get_private_value(scope, args.this(), slot).unwrap_or_else(|| v8::null(scope).into()));
}

fn set_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    slot: &'static str,
    event_type: &str,
) {
    let watcher = args.this();
    simple_object_event_set_handler(scope, watcher, event_type, slot, args.get(0));
}

fn oncancel_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    get_handler(scope, args, rv, ONCANCEL_SLOT);
}
fn oncancel_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_handler(scope, args, ONCANCEL_SLOT, "cancel");
}
fn onclose_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    get_handler(scope, args, rv, ONCLOSE_SLOT);
}
fn onclose_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_handler(scope, args, ONCLOSE_SLOT, "close");
}
