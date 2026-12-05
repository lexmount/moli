use super::{
    context_bootstrap::CHILD_BROWSING_CONTEXT_HANDLE_SLOT as WINDOW_CHILD_CONTEXT_HANDLE_SLOT,
    context_bootstrap::ResolvedSimpleEventTarget,
    context_bootstrap::event_initialized,
    context_bootstrap::event_is_dispatching,
    context_bootstrap::event_is_mouse_event,
    context_bootstrap::increment_performance_event_count,
    context_bootstrap::mark_event_trusted,
    context_bootstrap::resolve_event_target,
    context_bootstrap::set_event_trusted,
    context_bootstrap::trusted_script_string_or_type_error,
    document_runtime::{DocumentContentSecurityPolicyViolation, DomHandle, EventTargetHandle},
    native_bridge::{
        ComputedStyleDescriptor, ComputedStylePseudoKey, ComputedStyleTargetKey,
        OwnerDispatchScope, PageScriptHost, PendingWindowMessage, PendingWindowMessageEndpoint,
        PendingWindowMessageSource, RuntimeObservableContextToken, WindowExecutionContextOwner,
        WindowOperationReceiver, WindowTaskTarget, active_child_window_handle,
        active_lightweight_popup_id,
        element::{
            ComputedStyleTargetContext, STYLE_DECLARATION_FORCED_EMPTY_COMPUTED_SLOT,
            STYLE_DECLARATION_PSEUDO_ELEMENT_SLOT, STYLE_DECLARATION_READ_DOCUMENT_SLOT,
            cache_computed_style_target, clamp_scroll_position, computed_style_target_context,
            dispatched_click_activation_target, finish_legacy_activation_for_dispatched_click,
            observable_event_relative_position, perform_click_default_action_for_dispatched_event,
            prepare_legacy_activation_for_dispatched_click, queue_scroll_observable_effects,
            throw_scroll_layout_error,
        },
        enter_active_child_window_scope, enter_top_level_lightweight_popup_scope,
        node_runtime_and_handle_from_object, node_runtime_and_handle_from_object_or_detached,
        throw_dom_exception,
    },
    script_provenance::CompiledStringProvenance,
    util::{
        context_host_from_global_bridge, context_host_ptr_from_context_slot,
        context_host_ptr_from_global_bridge, context_host_ptr_from_window_object,
        get_private_value, script_base_url_from_continuation_data,
        script_base_url_from_host_defined_options, set_private_value, throw_type_error, v8_string,
        v8str,
    },
    webidl,
};
use crate::event_listener_args::{
    AddEventListenerArgs, RemoveEventListenerArgs, parse_listener_args,
};
use crate::event_type::{EventType, EventTypeKey};
use crate::native_bridge::animation::css::queue_animation_start_for_listener_target;
use crate::web_api_interfaces;
use moli_webapi::events::{
    construct_native_event, init::EventInit, kind::EventSubclassKind,
    state::MOUSE_EVENT_RELATIVE_POSITION_SLOT, subclasses::event_subclass_kind,
};
pub(crate) use moli_webapi::idle_deadline::install_idle_deadline_template_bindings;
use moli_webapi::window_values::options::{IdleRequestOptions, WindowPostMessageOptionsArgs};
use std::time::{Duration, Instant};
use url::Url;

mod animation_frames;

const WINDOW_SCROLL_X_SLOT: &str = "__moliWindowScrollX";
const WINDOW_SCROLL_Y_SLOT: &str = "__moliWindowScrollY";
const IDLE_OPPORTUNITY_DELAY_MS: u32 = 1;
pub(crate) const TOP_WINDOW_MESSAGE_ENDPOINT_SLOT: &str = "__moliTopWindowMessageEndpoint";

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.requestAnimationFrame")]
struct WindowRequestAnimationFrameArgs {
    #[webidl(
        required,
        converter = "callback_function",
        missing_message = "Failed to execute 'requestAnimationFrame' on 'Window': parameter 1 is not a function."
    )]
    callback: webidl::WebIdlCallbackFunction,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.requestIdleCallback")]
struct WindowRequestIdleCallbackArgs {
    #[webidl(
        required,
        converter = "callback_function",
        missing_message = "Failed to execute 'requestIdleCallback' on 'Window': parameter 1 is not a function."
    )]
    callback: webidl::WebIdlCallbackFunction,
    #[webidl(dictionary)]
    options: IdleRequestOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.cancelAnimationFrame")]
struct WindowCancelAnimationFrameArgs {
    #[webidl(required, converter = "unsigned_long")]
    handle: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.cancelIdleCallback")]
struct WindowCancelIdleCallbackArgs {
    #[webidl(required, converter = "unsigned_long")]
    handle: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.postMessage")]
struct WindowPostMessageLegacyArgs<'s> {
    #[webidl(required, converter = "raw")]
    message: v8::Local<'s, v8::Value>,
    #[webidl(required, converter = "usv_string")]
    target_origin: String,
    #[webidl(sequence, converter = "raw", default = Vec::new())]
    transfer: Vec<v8::Local<'s, v8::Object>>,
}

struct WindowPostMessageArgs<'s> {
    message: v8::Local<'s, v8::Value>,
    target_origin: String,
    transfer: Vec<v8::Local<'s, v8::Object>>,
}

impl<'s> webidl::WebIdlArguments<'s> for WindowPostMessageArgs<'s> {
    fn parse_arguments(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
    ) -> Result<Self, webidl::WebIdlError> {
        let origin_or_options = args.get(1);
        // Three arguments select the legacy signature before type discrimination.
        if args.length() <= 2
            && (origin_or_options.is_null_or_undefined() || origin_or_options.is_object())
        {
            let parsed = webidl::try_parse_args::<WindowPostMessageOptionsArgs>(scope, args)?;
            Ok(Self {
                message: parsed.message,
                target_origin: parsed.options.target_origin,
                transfer: parsed.options.serialization.transfer,
            })
        } else {
            let parsed = webidl::try_parse_args::<WindowPostMessageLegacyArgs>(scope, args)?;
            Ok(Self {
                message: parsed.message,
                target_origin: parsed.target_origin,
                transfer: parsed.transfer,
            })
        }
    }
}

pub(crate) fn capture_window_event_target_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    host: &PageScriptHost,
) -> Option<WindowOperationReceiver> {
    // The generated binding has already applied the receiver's access policy.
    web_api_interfaces::Window::is_instance(scope, receiver)
        .then(|| WindowOperationReceiver::capture_after_access_check(scope, receiver, host))
}

fn captured_window_event_target(
    receiver: WindowOperationReceiver,
    host: &PageScriptHost,
) -> Option<EventTargetHandle> {
    let binding = receiver.resolve_live_binding(host)?;
    match binding.dispatch_scope() {
        OwnerDispatchScope::Child(handle) => host
            .current_child_window_event_target(handle)
            .map(EventTargetHandle::ChildWindow),
        OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => {
            Some(EventTargetHandle::Window)
        }
    }
}

pub(super) fn event_target_add_event_listener_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(identity) = resolve_event_target(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(target) = ResolvedSimpleEventTarget::from_identity(scope, identity) {
        target.add_event_listener(scope, &args);
        return;
    }
    let Some(host_ptr) = event_target_host(scope, identity.listener_owner) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let window_receiver = capture_window_event_target_receiver(scope, args.this(), host);
    let parsed = parse_listener_args::<AddEventListenerArgs>(scope, &args, "addEventListener");
    let Some(call) = parsed else {
        return;
    };
    register_dom_event_target_listener(
        scope,
        identity.listener_owner,
        host_ptr,
        window_receiver,
        call,
    );
}

/// Native algorithms enter after Web IDL conversion, without consulting an
/// author-visible addEventListener method or converting dictionary members twice.
pub(crate) fn register_event_target_webidl_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    call: AddEventListenerArgs<'s>,
) {
    let Some(identity) = resolve_event_target(scope, receiver) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if ResolvedSimpleEventTarget::from_identity(scope, identity).is_some() {
        if let Some(listener) = call.listener {
            crate::context_bootstrap::simple_object_event_target_register_webidl_listener(
                scope,
                identity.listener_owner,
                call.event_type,
                listener,
                call.options.options,
                call.options.signal,
            );
        }
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let window_receiver =
        capture_window_event_target_receiver(scope, receiver, unsafe { &*host_ptr });
    register_dom_event_target_listener(
        scope,
        identity.listener_owner,
        host_ptr,
        window_receiver,
        call,
    );
}

fn register_dom_event_target_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    listener_owner: v8::Local<'s, v8::Object>,
    host_ptr: *mut PageScriptHost,
    window_receiver: Option<WindowOperationReceiver>,
    call: AddEventListenerArgs<'s>,
) {
    let host_ptr = if window_receiver.is_none() {
        native_event_target_host(scope, listener_owner).unwrap_or(host_ptr)
    } else {
        host_ptr
    };
    let host = unsafe { &mut *host_ptr };
    let Some(listener) = call.listener else {
        return;
    };
    let options = call.options.options;
    let capture = options.capture;
    let once = options.once;
    let signal = call.options.signal.map(|signal| signal.value());
    if let Some(signal) = signal
        && host.abort_signal_aborted(scope, signal)
    {
        return;
    }
    let target = if let Some(receiver) = window_receiver {
        let Some(target) = captured_window_event_target(receiver, host) else {
            return;
        };
        Some(target)
    } else {
        event_target_handle_from_receiver(scope, listener_owner, host_ptr, host)
    };
    let Some(target) = target else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let passive = options
        .passive
        .unwrap_or_else(|| default_passive_value(host, target, &call.event_type));
    let callback = v8::Local::<v8::Object>::try_from(listener.value(scope))
        .expect("converted EventListener must remain an object");
    let callback_relevant_context = listener.relevant_context(scope);
    let incumbent_context = listener.incumbent_context(scope);
    let Some(callback_id) = host.register_target_event_listener(
        scope,
        target,
        &call.event_type,
        callback,
        callback_relevant_context,
        incumbent_context,
        capture,
        once,
        passive,
    ) else {
        return;
    };
    if let Some(signal) = signal {
        host.register_abort_target_listener(
            scope,
            signal,
            identity.listener_owner,
            target,
            &call.event_type,
            callback_id,
            capture,
        );
    }
    if !matches!(target, EventTargetHandle::ChildWindow(_))
        && matches!(
            call.event_type.as_str(),
            Some("animationstart" | "webkitAnimationStart")
        )
    {
        queue_animation_start_for_listener_target(scope, host_ptr, target);
    }
    if !matches!(target, EventTargetHandle::ChildWindow(_))
        && matches!(
            call.event_type.as_str(),
            Some("transitionrun" | "transitionstart" | "transitionend" | "transitioncancel")
        )
    {
        unsafe { &mut *host_ptr }.queue_animation_transition_scan();
    }
}

fn default_passive_value(
    host: &PageScriptHost,
    target: EventTargetHandle,
    event_type: &(impl EventTypeKey + ?Sized),
) -> bool {
    if !matches!(
        event_type.as_str(),
        Some("touchstart" | "touchmove" | "wheel" | "mousewheel")
    ) {
        return false;
    }
    match target {
        EventTargetHandle::Window
        | EventTargetHandle::ChildWindow(_)
        | EventTargetHandle::PopupWindow(_) => true,
        EventTargetHandle::Node(handle) => {
            let dom_host = host.dom_host();
            if dom_host
                .node(handle)
                .is_some_and(moli_dom::native::Node::is_document)
            {
                return true;
            }
            let Some(document) = dom_host.owner_document_handle(handle) else {
                return false;
            };
            dom_host
                .dom()
                .document_element_handle_for_document(document)
                == Some(handle)
                || dom_host.document_body_handle_for_document(document) == Some(handle)
        }
    }
}

pub(super) fn event_target_remove_event_listener_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(identity) = resolve_event_target(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(target) = ResolvedSimpleEventTarget::from_identity(scope, identity) {
        target.remove_event_listener(scope, &args);
        return;
    }
    let Some(host_ptr) = event_target_host(scope, identity.listener_owner) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let window_receiver = capture_window_event_target_receiver(scope, args.this(), host);
    let Some(call) =
        parse_listener_args::<RemoveEventListenerArgs>(scope, &args, "removeEventListener")
    else {
        return;
    };
    let host_ptr = if window_receiver.is_none() {
        native_event_target_host(scope, args.this()).unwrap_or(host_ptr)
    } else {
        host_ptr
    };
    let host = unsafe { &mut *host_ptr };
    let Some(listener) = call.listener else {
        return;
    };
    let capture = call.options.capture;
    let target = if let Some(receiver) = window_receiver {
        let Some(target) = captured_window_event_target(receiver, host) else {
            return;
        };
        Some(target)
    } else {
        event_target_handle_from_receiver(scope, identity.listener_owner, host_ptr, host)
    };
    let Some(target) = target else {
        if crate::context_bootstrap::is_window_receiver(scope, args.this()) {
            return;
        }
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let callback = v8::Local::<v8::Object>::try_from(listener.value(scope))
        .expect("converted EventListener must remain an object");
    host.remove_registered_event_listener(scope, target, &call.event_type, callback, capture);
}

pub(super) fn event_target_dispatch_event_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    // IndexedDB retains its transaction-owner dispatch scope while sharing the
    // public EventTarget operation with every other interface.
    if crate::web_api_interfaces::IDBDatabase::is_instance(scope, args.this())
        || crate::web_api_interfaces::IDBRequest::is_instance(scope, args.this())
        || crate::web_api_interfaces::IDBTransaction::is_instance(scope, args.this())
    {
        crate::context_bootstrap::dispatch_indexed_db_event_callback(scope, args, rv);
        return;
    }
    let Some(identity) = resolve_event_target(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(target) = ResolvedSimpleEventTarget::from_identity(scope, identity) {
        target.dispatch_event(scope, &args, &mut rv);
        return;
    }
    let Some(host_ptr) = event_target_host(scope, identity.listener_owner) else {
        rv.set_bool(false);
        return;
    };
    let host_ptr = native_event_target_host(scope, args.this()).unwrap_or(host_ptr);
    let host = unsafe { &mut *host_ptr };
    let window_receiver = capture_window_event_target_receiver(scope, args.this(), host);
    let target = if window_receiver.is_none() {
        event_target_handle_from_receiver(scope, identity.listener_owner, host_ptr, host)
    } else {
        None
    };
    if window_receiver.is_none() && target.is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let event_value = args.get(0);
    if !event_value.is_object() || event_value.is_function() {
        throw_type_error(
            scope,
            "Failed to execute 'dispatchEvent': parameter 1 is not an object.",
        );
        return;
    }
    let Ok(event) = v8::Local::<v8::Object>::try_from(event_value) else {
        throw_type_error(
            scope,
            "Failed to execute 'dispatchEvent': parameter 1 is not an object.",
        );
        return;
    };

    let event = v8::Global::new(scope, event);
    let event = v8::Local::new(scope, &event);
    match event_initialized(scope, event) {
        Some(true) => {}
        Some(false) => {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "Failed to execute 'dispatchEvent': event is not initialized.",
            );
            return;
        }
        None => {
            throw_type_error(
                scope,
                "Failed to execute 'dispatchEvent': parameter 1 is not an Event.",
            );
            return;
        }
    }
    if event_is_dispatching(scope, event) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Failed to execute 'dispatchEvent': event is already being dispatched.",
        );
        return;
    }

    set_event_trusted(scope, event, false);
    let Some(event_type) = event_type_value(scope, event) else {
        return;
    };
    if let Some(receiver) = window_receiver {
        let Some(binding) = receiver.resolve_live_binding(host) else {
            rv.set_bool(true);
            return;
        };
        let event = v8::Global::new(scope, event);
        let result = binding.with_current_scope(scope, host_ptr, |scope, dispatch_scope| {
            let event = v8::Local::new(scope, &event);
            let host = unsafe { &mut *host_ptr };
            if let OwnerDispatchScope::Child(handle) = dispatch_scope {
                host.dispatch_child_window_event(scope, handle, &event_type, event);
                Ok(!crate::context_bootstrap::event_bool_attribute(
                    scope,
                    event,
                    "defaultPrevented",
                ))
            } else {
                host.dispatch_public_event(scope, host_ptr, EventTargetHandle::Window, event)
                    .map(|dispatch| {
                        if let Some(event_type) = event_type.as_str() {
                            increment_performance_event_count(scope, event_type);
                        }
                        dispatch.dispatch_event_return_value()
                    })
            }
        });
        match result {
            Some(Ok(returned)) => rv.set_bool(returned),
            Some(Err(message)) => throw_type_error(scope, &message),
            None => rv.set_bool(true),
        }
        return;
    }
    let Some(target) = target else {
        rv.set_bool(false);
        return;
    };
    // Binding validation precedes this test. Reject a retired framed
    // Document before click pre-activation, counters or Event mutation.
    if let EventTargetHandle::Node(node) = target
        && host.document_execution_context_for_node(node).is_none()
    {
        rv.set_bool(false);
        return;
    }
    let click_activation = if event_type.is_type("click")
        && event_is_mouse_event(scope, event)
        && let EventTargetHandle::Node(handle) = target
    {
        dispatched_click_activation_target(
            host,
            handle,
            crate::context_bootstrap::event_bool_attribute(scope, event, "bubbles"),
            crate::context_bootstrap::event_bool_attribute(scope, event, "composed"),
        )
        .map(|activation| (activation, handle))
    } else {
        None
    };
    let legacy_click_activation = click_activation.and_then(|(activation, _)| {
        prepare_legacy_activation_for_dispatched_click(scope, host_ptr, activation)
    });
    match host.dispatch_public_event(scope, host_ptr, target, event) {
        Ok(dispatch) => {
            let return_value = dispatch.dispatch_event_return_value();
            if let Some(event_type) = event_type.as_str() {
                increment_performance_event_count(scope, event_type);
            }
            if let Some(activation) = legacy_click_activation {
                finish_legacy_activation_for_dispatched_click(
                    scope,
                    host_ptr,
                    activation,
                    return_value,
                );
            }
            if return_value && let Some((handle, event_target)) = click_activation {
                perform_click_default_action_for_dispatched_event(
                    scope,
                    host_ptr,
                    handle,
                    event_target,
                    event,
                );
            }
            rv.set_bool(return_value);
        }
        Err(message) => throw_type_error(scope, &message),
    }
}

fn event_type_value(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
) -> Option<EventType> {
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, v8str(scope, "type").into())
        .and_then(|value| value.to_string(scope))
        .map(|value| EventType::from_v8(scope, value))
}

pub(super) fn window_set_timeout_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(0);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(handler) = prepare_window_timer_handler(scope, host_ptr, args.get(0), "setTimeout")
    else {
        return;
    };
    let delay_ms = parse_timer_delay_ms(scope, &args, "Window.setTimeout");
    let runtime = unsafe { &mut *host_ptr };
    let timeout_id = match handler {
        WindowTimerHandler::Function(callback) => {
            let extra_args = collect_timer_extra_args(scope, &args);
            runtime.queue_window_timer_callback(
                scope,
                callback,
                args.this(),
                delay_ms,
                crate::host::HostTimerOwner::Window,
                extra_args,
            )
        }
        WindowTimerHandler::Source(source) => {
            let provenance = window_timer_provenance(scope, host_ptr, args.this());
            let context = scope.get_current_context();
            runtime.queue_source_timeout_with_receiver(
                scope,
                context,
                args.this(),
                source,
                provenance,
                delay_ms,
                crate::host::HostTimerOwner::Window,
                Vec::new(),
            )
        }
    };
    rv.set_uint32(timeout_id);
}

pub(super) fn window_set_interval_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(0);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(handler) = prepare_window_timer_handler(scope, host_ptr, args.get(0), "setInterval")
    else {
        return;
    };
    let delay_ms = parse_timer_delay_ms(scope, &args, "Window.setInterval");
    let runtime = unsafe { &mut *host_ptr };
    let interval_id = match handler {
        WindowTimerHandler::Function(callback) => {
            let extra_args = collect_timer_extra_args(scope, &args);
            runtime.queue_window_timer_callback_interval(
                scope,
                callback,
                args.this(),
                delay_ms,
                crate::host::HostTimerOwner::Window,
                extra_args,
            )
        }
        WindowTimerHandler::Source(source) => {
            let provenance = window_timer_provenance(scope, host_ptr, args.this());
            let context = scope.get_current_context();
            runtime.queue_source_interval_with_receiver(
                scope,
                context,
                args.this(),
                source,
                provenance,
                delay_ms,
                crate::host::HostTimerOwner::Window,
                Vec::new(),
            )
        }
    };
    rv.set_uint32(interval_id);
}

enum WindowTimerHandler {
    Function(webidl::WebIdlCallbackFunction),
    Source(String),
}

fn prepare_window_timer_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    value: v8::Local<'s, v8::Value>,
    timer_name: &'static str,
) -> Option<WindowTimerHandler> {
    if let Ok(callback) = v8::Local::<v8::Object>::try_from(value)
        && callback.is_callable()
    {
        let current_context = scope.get_current_context();
        let relevant_context = callback
            .get_creation_context(scope)
            .unwrap_or(current_context);
        let incumbent_context = scope.get_incumbent_context().unwrap_or(current_context);
        let callback = webidl::WebIdlCallbackFunction::try_new(
            scope,
            callback,
            relevant_context,
            incumbent_context,
        )
        .expect("a callable timer handler must convert to a callback function");
        return Some(WindowTimerHandler::Function(callback));
    }
    let requirements = unsafe { &*host_ptr }.trusted_types_for_script_requirements(scope);
    let sink = match timer_name {
        "setInterval" => "Window setInterval",
        _ => "Window setTimeout",
    };
    let source = trusted_script_string_or_type_error(scope, value, requirements, sink, timer_name)?;
    let host = unsafe { &mut *host_ptr };
    let allow_trusted_types_eval =
        requirements.is_enforced() && host.allows_trusted_types_eval(scope);
    host.allows_eval_code_generation_by_csp(scope, allow_trusted_types_eval, Some(source.as_str()))
        .then_some(WindowTimerHandler::Source(source))
}

fn window_timer_provenance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    receiver: v8::Local<'s, v8::Object>,
) -> CompiledStringProvenance {
    let source_url = window_timer_source_url(scope, host_ptr, receiver);
    let module_base_url = window_timer_script_base_url(scope).unwrap_or_else(|| source_url.clone());
    CompiledStringProvenance::new(source_url, module_base_url)
}

fn window_timer_source_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    receiver: v8::Local<'s, v8::Object>,
) -> Url {
    let host = unsafe { &*host_ptr };
    if let Some(endpoint) = window_message_endpoint_from_receiver(scope, receiver) {
        let owner_url = match endpoint {
            PendingWindowMessageEndpoint::TopWindow => Some(host.document_url().clone()),
            PendingWindowMessageEndpoint::ChildWindow(handle) => {
                host.child_browsing_context_current_url(handle)
            }
            PendingWindowMessageEndpoint::LightweightPopup(popup_id) => {
                host.lightweight_popup_document_url(popup_id)
            }
        };
        if let Some(owner_url) = owner_url {
            return owner_url;
        }
    }
    scope
        .get_current_context()
        .global(scope)
        .get(scope, v8str(scope, "location").into())
        .and_then(|location| v8::Local::<v8::Object>::try_from(location).ok())
        .and_then(|location| location.get(scope, v8str(scope, "href").into()))
        .and_then(|href| href.to_string(scope))
        .map(|href| href.to_rust_string_lossy(scope))
        .filter(|href| !href.is_empty())
        .and_then(|href| Url::parse(&href).ok())
        .unwrap_or_else(|| host.document_url().clone())
}

fn window_timer_script_base_url(scope: &mut v8::PinScope<'_, '_>) -> Option<Url> {
    if let Some(options) = scope.get_current_host_defined_options()
        && let Some(base_url) = script_base_url_from_host_defined_options(scope, options)
    {
        return Some(base_url);
    }
    script_base_url_from_continuation_data(scope)
}

pub(super) fn window_clear_timer_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let id_val = args.get(0);
    let id = id_val.number_value(scope).unwrap_or(0.0) as u32;
    cancel_window_timer_for_receiver(scope, args.this(), id);
}

pub(super) fn window_cancel_animation_frame_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        animation_frames::cancel(scope, args, host_ptr);
    }
}

pub(super) fn window_cancel_idle_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WindowCancelIdleCallbackArgs>(scope, &args) else {
        return;
    };
    cancel_window_timer_for_receiver(scope, args.this(), parsed.handle);
}

fn cancel_window_timer_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    id: u32,
) {
    if id == 0 {
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let runtime = unsafe { &mut *host_ptr };
    let _ = runtime.cancel_window_timer_for_receiver(scope, receiver, id);
}

pub(super) fn window_request_animation_frame_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(0);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    animation_frames::request(scope, args, rv, host_ptr);
}

pub(super) fn window_request_idle_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(0);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<WindowRequestIdleCallbackArgs>(scope, &args) else {
        return;
    };

    let timeout_deadline_ms = parsed
        .options
        .timeout
        .filter(|timeout_ms| *timeout_ms > 0)
        .map(|timeout_ms| current_time_ms() + timeout_ms as f64)
        .unwrap_or(-1.0);
    let runtime = unsafe { &mut *host_ptr };
    let timeout_id = runtime.queue_window_idle_callback(
        scope,
        parsed.callback,
        args.this(),
        timeout_deadline_ms,
        IDLE_OPPORTUNITY_DELAY_MS,
        crate::host::HostTimerOwner::Window,
    );
    rv.set_uint32(timeout_id);
}

pub(crate) fn window_post_message_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = args
        .this()
        .get_creation_context(scope)
        .and_then(crate::util::context_host_ptr_from_context_slot)
        .or_else(|| context_host_ptr_from_global_bridge(scope))
    else {
        rv.set_undefined();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(target_endpoint) = window_message_endpoint_from_receiver(scope, args.this()) else {
        crate::native_bridge::throw_cross_origin_type_error(
            scope,
            "Failed to execute 'postMessage' on 'Window': Illegal invocation.",
        );
        return;
    };
    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    // Capture the incumbent Window at acceptance, including related Pages.
    // Ambient dispatch markers are only a fallback for legacy execution paths.
    let related_source = incumbent_related_page_message_source(scope, host_ptr);
    let source_identity = related_source
        .as_ref()
        .map(|(identity, _, _)| *identity)
        .or_else(|| {
            incumbent_window_message_source_identity(scope, host)
                .or_else(|| {
                    active_lightweight_popup_id(scope)
                        .map(PendingWindowMessageEndpoint::LightweightPopup)
                        .and_then(|endpoint| {
                            current_window_message_source_identity(scope, host, endpoint)
                        })
                })
                .or_else(|| {
                    host.current_window_message_source().and_then(|endpoint| {
                        current_window_message_source_identity(scope, host, endpoint)
                    })
                })
                .or_else(|| {
                    let endpoint = active_child_window_handle(scope)
                        .or_else(|| {
                            child_window_handle(scope, scope.get_current_context().global(scope))
                        })
                        .map(PendingWindowMessageEndpoint::ChildWindow)
                        .unwrap_or(PendingWindowMessageEndpoint::TopWindow);
                    current_window_message_source_identity(scope, host, endpoint)
                })
        });
    let Some((source_endpoint, source_owner, source_realm_token)) = source_identity else {
        rv.set_undefined();
        return;
    };
    let source = PendingWindowMessageSource::new(source_endpoint, source_owner, source_realm_token);

    let target_dispatch_scope = target_endpoint.dispatch_scope();
    let target_owner = host.current_window_execution_context_owner(target_dispatch_scope);
    let Some(source_security) = related_source
        .as_ref()
        .map(|(_, security, _)| security.clone())
        .or_else(|| window_message_endpoint_security(host, source_endpoint))
    else {
        rv.set_undefined();
        return;
    };
    let Some(source_origin) = source_security.serialized_origin().map(str::to_owned) else {
        rv.set_undefined();
        return;
    };
    // Retain a page-local same-origin WindowProxy before conversions can
    // retire its Document. Cross-origin sources keep owner-based resolution,
    // including null after retirement. Always use the incumbent's default
    // world rather than the callee's context or an isolated sender world.
    let source_window = if let Some((_, _, window)) = related_source {
        Some(window)
    } else if let Some((_, context)) =
        host.window_execution_context(scope, source_owner, source_endpoint.dispatch_scope())
    {
        // A lightweight popup has its own native identity and WindowProxy even
        // when this backend shares the opener's V8 context. Keep that identity
        // for authorization and delivery instead of substituting context.global().
        let identity = match source_endpoint {
            PendingWindowMessageEndpoint::LightweightPopup(_) => host
                .current_registered_window_execution_context_identity(
                    source_endpoint.dispatch_scope(),
                )
                .filter(|identity| identity.owner() == source_owner),
            _ => host.window_execution_context_identity_for_access_check(context),
        };
        if identity.is_some_and(|identity| {
            host.window_execution_context_can_access_dispatch_scope(identity, target_dispatch_scope)
        }) {
            let window = match source_endpoint {
                PendingWindowMessageEndpoint::LightweightPopup(id) => {
                    host.lightweight_popup_window(scope, id)
                }
                _ => Some(context.global(scope)),
            };
            window.map(|window| v8::Global::new(scope, window))
        } else {
            None
        }
    } else {
        None
    };

    let Some(parsed) = webidl::parse_args::<WindowPostMessageArgs>(scope, &args) else {
        return;
    };
    let normalized_target_origin = parsed.target_origin;
    let Some(prepared) = crate::context_bootstrap::prepare_value_for_window_post_message(
        scope,
        parsed.message,
        parsed.transfer,
        source_security,
    ) else {
        return;
    };

    // Serialization precedes target checks even for a retained, discarded
    // Window. Captured ownership must never resolve to a replacement Window.
    let Some(target_owner) = target_owner else {
        prepared.discard(scope);
        rv.set_undefined();
        return;
    };
    if let PendingWindowMessageEndpoint::ChildWindow(handle) = target_endpoint
        && !host.child_window_proxy_is_current(scope, handle, args.this())
    {
        prepared.discard(scope);
        rv.set_undefined();
        return;
    }
    if let PendingWindowMessageEndpoint::LightweightPopup(popup_id) = target_endpoint
        && !host.ensure_lightweight_popup_execution_context(scope, popup_id)
    {
        prepared.discard(scope);
        rv.set_undefined();
        return;
    }
    let target = WindowTaskTarget::new(target_dispatch_scope, target_owner);

    let Some(target_origin) = window_message_endpoint_origin(host, target_endpoint) else {
        prepared.discard(scope);
        rv.set_undefined();
        return;
    };
    let Some(target_origin_match) = normalized_window_post_message_target_origin(
        scope,
        &normalized_target_origin,
        &source_origin,
    ) else {
        if moli_trace::window_message_trace_enabled() {
            tracing::info!(
                target: "moli_window_message_trace",
                ?source,
                ?target,
                source_origin = %source_origin,
                target_origin = %target_origin,
                requested_target_origin = %normalized_target_origin,
                stage = "post_message_invalid_target_origin",
            );
        }
        prepared.discard(scope);
        return;
    };
    let Some(data) = prepared.commit_message_ports(scope) else {
        return;
    };

    if moli_trace::window_message_trace_enabled() {
        tracing::info!(
            target: "moli_window_message_trace",
            ?source,
            ?target,
            source_owner = ?source.owner(),
            source_realm = ?source.realm_token(),
            target_owner = ?target.owner(),
            source_origin = %source_origin,
            target_origin = %target_origin,
            requested_target_origin = %normalized_target_origin,
            stage = "post_message_queued",
        );
    }
    let task_id = host.queue_window_message(PendingWindowMessage {
        target,
        source,
        source_window,
        data,
        origin: source_origin,
        intended_target_origin: target_origin_match,
    });
    let sender = host.page_window_message_sender().clone();
    if sender.send(target, task_id).is_err() {
        let discarded = host.discard_pending_window_message_task(task_id);
        assert!(
            discarded,
            "closed Window.postMessage route lost its local payload"
        );
    }
    rv.set_undefined();
}

pub(crate) fn signal_pending_window_message_reconsideration(host: &PageScriptHost) {
    let has_pending = host.has_pending_window_messages();
    if has_pending {
        host.signal_pending_window_message_reconsideration();
    }
    if moli_trace::window_message_trace_enabled() {
        tracing::info!(
            target: "moli_window_message_trace",
            has_pending,
            stage = "post_message_task_reconsideration",
        );
    }
}

pub(crate) fn normalized_window_post_message_target_origin(
    scope: &mut v8::PinScope<'_, '_>,
    target_origin: &str,
    source_origin: &str,
) -> Option<Option<String>> {
    if target_origin == "*" {
        return Some(None);
    }
    if target_origin == "/" {
        return Some(Some(source_origin.to_owned()));
    }
    let Ok(url) = Url::parse(target_origin) else {
        throw_dom_exception(
            scope,
            "SyntaxError",
            12,
            "Failed to execute 'postMessage' on 'Window': Invalid target origin.",
        );
        return None;
    };
    Some(Some(moli_url::origin_ascii_serialization(&url)))
}

pub(crate) fn target_origin_matches(
    normalized_target_origin: Option<&str>,
    target_origin: &str,
) -> bool {
    normalized_target_origin
        .map(|origin| origin == target_origin)
        .unwrap_or(true)
}

pub(super) fn window_scroll_to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    window_scroll_callback(scope, args, rv, false);
}

pub(super) fn window_scroll_by_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    window_scroll_callback(scope, args, rv, true);
}

fn window_scroll_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    relative: bool,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let receiver = crate::native_bridge::WindowOperationReceiver::capture_after_access_check(
        scope,
        args.this(),
        unsafe { &*host_ptr },
    );
    // Conversion runs in the function's realm, before entering the receiver's
    // Window. A getter can scroll, remove or navigate that Window.
    let Some(options) = crate::scroll_options::try_coordinates(scope, &args)
        .map_err(|error| webidl::throw_error(scope, &error))
        .ok()
    else {
        return;
    };
    let promise = if let Some(binding) = receiver.resolve_live_binding(unsafe { &*host_ptr }) {
        binding
            .with_current_scope(scope, host_ptr, |scope, dispatch_scope| {
                let (current_x, current_y) = current_window_scroll_position(scope);
                let (x, y) = options.resolve(current_x, current_y, relative);
                let runtime = unsafe { &*host_ptr };
                let (document, root) = window_scroll_target(scope, runtime);
                // Compare and publish the applied position so a request past an edge
                // can't schedule another scroll event at the same offset.
                let (x, y) = if runtime.layout_policy().uses_real_layout() {
                    let Some(root) = root else {
                        return resolved_scroll_promise(scope);
                    };
                    match clamp_scroll_position(runtime, root, x, y) {
                        Ok(Some(position)) => position,
                        // A lightweight popup can have a live Window and root before
                        // its first snapshot. Keep its own offsets until measurable.
                        Ok(None)
                            if matches!(
                                dispatch_scope,
                                OwnerDispatchScope::LightweightPopup(_)
                            ) =>
                        {
                            (x.max(0.0), y.max(0.0))
                        }
                        Ok(None) => return resolved_scroll_promise(scope),
                        Err(error) => {
                            let operation = if relative { "scrollBy" } else { "scrollTo" };
                            throw_scroll_layout_error(scope, operation, error);
                            return None;
                        }
                    }
                } else {
                    // Mock has no measured scroll range and stores synthetic offsets.
                    (x.max(0.0), y.max(0.0))
                };
                apply_window_scroll(scope, host_ptr, document, root, x, y);
                resolved_scroll_promise(scope)
            })
            .flatten()
    } else {
        // There is no active viewport after removal or Window replacement.
        resolved_scroll_promise(scope)
    };
    if let Some(promise) = promise {
        rv.set(v8::Local::new(scope, promise).into());
    }
}

fn resolved_scroll_promise(scope: &mut v8::PinScope<'_, '_>) -> Option<v8::Global<v8::Promise>> {
    // Scrolling currently completes synchronously. Successful operations use
    // the receiver's realm; the binding rejects conversion errors in the
    // function's realm before entering the receiver.
    let resolver = v8::PromiseResolver::new(scope)?;
    let undefined = v8::undefined(scope);
    resolver.resolve(scope, undefined.into())?;
    Some(v8::Global::new(scope, resolver.get_promise(scope)))
}

fn window_scroll_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
) -> (Option<DomHandle>, Option<DomHandle>) {
    let document = runtime
        .current_window_document_task_target(scope)
        .and_then(|target| {
            runtime.window_document_handle_for_dispatch_scope(target.dispatch_scope())
        });
    let root = document.and_then(|document| {
        runtime
            .dom_host()
            .dom()
            .document_element_handle_for_document(document)
    });
    (document, root)
}

pub(crate) fn scroll_window_to(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    x: f64,
    y: f64,
) {
    let (document, root) = window_scroll_target(scope, unsafe { &*host_ptr });
    apply_window_scroll(scope, host_ptr, document, root, x, y);
}

fn apply_window_scroll(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    document: Option<DomHandle>,
    scrolling_element: Option<DomHandle>,
    x: f64,
    y: f64,
) {
    let scrolling_element_changed = scrolling_element.is_some_and(|handle| {
        unsafe { &mut *host_ptr }
            .dom_host_mut()
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_scroll_left(x) | element.set_scroll_top(y))
    });
    let window = current_scroll_window(scope);
    if !set_scroll_position(scope, window, x, y) && !scrolling_element_changed {
        return;
    }
    unsafe { &*host_ptr }.note_realtime_scroll_change(scrolling_element);
    queue_scroll_observable_effects(scope, host_ptr, document, true);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.getComputedStyle")]
pub(crate) struct GetComputedStyleArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Element)]
    pub(crate) element: v8::Local<'s, v8::Object>,
    #[webidl(nullable)]
    pseudo_element: Option<String>,
}

impl GetComputedStyleArgs<'_> {
    pub(crate) fn pseudo_argument(&self) -> ComputedStylePseudoArgument {
        computed_style_pseudo_argument(self.pseudo_element.as_deref().map_or(
            moli_selector::GetComputedStylePseudoElement::OriginatingElement,
            moli_selector::get_computed_style_pseudo_element,
        ))
    }
}

pub(crate) fn current_window_scroll_position(scope: &mut v8::PinScope<'_, '_>) -> (f64, f64) {
    let window = current_scroll_window(scope);
    (scroll_x(scope, window), scroll_y(scope, window))
}

fn current_scroll_window<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    // Native dispatch scopes retain the receiver's canonical Window.
    active_lightweight_popup_id(scope)
        .and_then(|popup_id| {
            let host_ptr = context_host_ptr_from_global_bridge(scope)?;
            unsafe { &*host_ptr }.lightweight_popup_window(scope, popup_id)
        })
        .unwrap_or_else(|| scope.get_current_context().global(scope))
}

pub(crate) fn window_get_computed_style_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_window_object(scope, args.this()) else {
        throw_type_error(
            scope,
            "Failed to execute 'getComputedStyle' on 'Window': Illegal invocation.",
        );
        return;
    };
    // Capture the receiver realm before conversion can run author code. A
    // discarded Window remains a valid receiver for this synchronous read;
    // it does not require a live execution-context dispatch binding.
    let receiver_context = if let Some(popup_id) =
        crate::native_bridge::lightweight_popup_id_from_window(scope, args.this())
    {
        unsafe { &mut *host_ptr }
            .ensure_popup_default_context(scope, popup_id)
            .ok()
    } else {
        args.this().get_creation_context(scope)
    };
    let Some(receiver_context) = receiver_context else {
        rv.set_null();
        return;
    };
    let child_window_handle = object_child_window_handle(scope, args.this());
    let Some(parsed) = webidl::parse_args::<GetComputedStyleArgs>(scope, &args) else {
        return;
    };
    let Ok((target_host_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, parsed.element)
    else {
        rv.set_null();
        return;
    };
    let pseudo_argument = parsed.pseudo_argument();
    let style = {
        let scope = &mut v8::ContextScope::new(scope, receiver_context);
        build_computed_style_object(
            scope,
            target_host_ptr,
            handle,
            child_window_handle.filter(|_| target_host_ptr == host_ptr),
            pseudo_argument,
        )
        .map(|style| v8::Global::new(scope, style))
    };
    match style {
        Some(style) => rv.set(v8::Local::new(scope, style).into()),
        None => rv.set_null(),
    }
}

pub(crate) fn build_computed_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    child_window_handle: Option<DomHandle>,
    pseudo_argument: ComputedStylePseudoArgument,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(child_window_handle) = child_window_handle {
        let _ = unsafe { &mut *host_ptr }
            .child_browsing_context_document_wrapper(scope, child_window_handle);
    }
    unsafe { &*host_ptr }.drain_pending_style_invalidations_for_computed_style_read();
    let host_ref = unsafe { &*host_ptr };
    let target_context =
        computed_style_target_context(scope, host_ref, handle, child_window_handle);
    let returns_empty_style = target_context.returns_empty_style(host_ref);
    if returns_empty_style {
        host_ref.retire_computed_style_for_inactive_handle(handle);
    }
    let read_document = match target_context {
        ComputedStyleTargetContext::PopupDocument { document_handle } => Some(document_handle),
        _ => None,
    };
    let ComputedStylePseudoArgument {
        forced_empty,
        pseudo_element,
        pseudo_key,
    } = pseudo_argument;
    let forced_empty = forced_empty
        || matches!(pseudo_key, ComputedStylePseudoKey::DetailsContent)
            && !host_ref.dom_host().is_html_element_named(handle, "details");
    let descriptor =
        ComputedStyleDescriptor::new(pseudo_key, computed_style_target_key(target_context));
    let host = unsafe { &mut *host_ptr };
    if let Some(shadow_root) = host.dom_host().containing_shadow_root(handle)
        && let Some(root) = host
            .native_bridge_mut()
            .wrap_handle(scope, host_ptr, shadow_root)
    {
        super::native_bridge::element::ensure_shadow_root_adopted_style_sheets_initialized(
            scope,
            host,
            shadow_root,
            root,
        );
    }
    let style = host
        .native_bridge_mut()
        .create_computed_style(scope, host_ptr, handle, descriptor)?;
    let empty = v8::Boolean::new(scope, forced_empty);
    set_private_value(
        scope,
        style,
        STYLE_DECLARATION_FORCED_EMPTY_COMPUTED_SLOT,
        empty.into(),
    );
    cache_computed_style_target(
        scope,
        host,
        style,
        handle,
        target_context,
        returns_empty_style,
    );
    set_private_value(
        scope,
        style,
        STYLE_DECLARATION_READ_DOCUMENT_SLOT,
        read_document
            .map(|document| v8::Integer::new_from_unsigned(scope, document.index_u32()).into())
            .unwrap_or_else(|| v8::undefined(scope).into()),
    );
    let pseudo_value = pseudo_element
        .as_deref()
        .and_then(|pseudo_element| v8_string(scope, pseudo_element).map(Into::into))
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(
        scope,
        style,
        STYLE_DECLARATION_PSEUDO_ELEMENT_SLOT,
        pseudo_value,
    );
    Some(style)
}

fn computed_style_target_key(target_context: ComputedStyleTargetContext) -> ComputedStyleTargetKey {
    match target_context {
        ComputedStyleTargetContext::ChildFrameDocument { frame_handle, .. } => {
            ComputedStyleTargetKey::ChildFrame(frame_handle)
        }
        ComputedStyleTargetContext::PopupDocument { document_handle } => {
            ComputedStyleTargetKey::PopupDocument(document_handle)
        }
        ComputedStyleTargetContext::ActiveDocument
        | ComputedStyleTargetContext::EmptyForDetached => ComputedStyleTargetKey::Dynamic,
    }
}

pub(crate) struct ComputedStylePseudoArgument {
    pub(crate) forced_empty: bool,
    pub(crate) pseudo_element: Option<String>,
    pub(crate) pseudo_key: ComputedStylePseudoKey,
}

impl ComputedStylePseudoArgument {
    pub(crate) fn originating_element() -> Self {
        Self {
            forced_empty: false,
            pseudo_element: None,
            pseudo_key: ComputedStylePseudoKey::Originating,
        }
    }
}

fn computed_style_pseudo_argument(
    pseudo_element: moli_selector::GetComputedStylePseudoElement,
) -> ComputedStylePseudoArgument {
    match pseudo_element {
        moli_selector::GetComputedStylePseudoElement::OriginatingElement => {
            ComputedStylePseudoArgument {
                forced_empty: false,
                pseudo_element: None,
                pseudo_key: ComputedStylePseudoKey::Originating,
            }
        }
        moli_selector::GetComputedStylePseudoElement::EmptyStyle => ComputedStylePseudoArgument {
            forced_empty: true,
            pseudo_element: None,
            pseudo_key: ComputedStylePseudoKey::ForcedEmpty,
        },
        moli_selector::GetComputedStylePseudoElement::PseudoElement(pseudo_element)
            if computed_style_pseudo_element_supported_by_stylo(&pseudo_element) =>
        {
            ComputedStylePseudoArgument {
                forced_empty: false,
                pseudo_key: ComputedStylePseudoKey::from_stylo_pseudo(&pseudo_element)
                    .unwrap_or(ComputedStylePseudoKey::ForcedEmpty),
                pseudo_element: Some(pseudo_element),
            }
        }
        moli_selector::GetComputedStylePseudoElement::PseudoElement(_) => {
            ComputedStylePseudoArgument {
                forced_empty: true,
                pseudo_element: None,
                pseudo_key: ComputedStylePseudoKey::ForcedEmpty,
            }
        }
    }
}

fn computed_style_pseudo_element_supported_by_stylo(pseudo_element: &str) -> bool {
    ComputedStylePseudoKey::from_stylo_pseudo(pseudo_element).is_some()
}

#[derive(Clone, Copy)]
enum MouseRelativeCoordinate {
    OffsetX,
    OffsetY,
    LayerX,
    LayerY,
}

fn mouse_event_relative_coordinates<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    use crate::context_bootstrap::{event_attribute, event_private_value, set_event_private_value};
    use moli_layout::LayoutPoint;

    if let Some(cached) = event_private_value(scope, event, MOUSE_EVENT_RELATIVE_POSITION_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        return Some(cached);
    }
    let read = |scope: &mut v8::PinScope<'s, '_>, name| {
        event_attribute(scope, event, name)
            .and_then(|value| value.number_value(scope))
            .unwrap_or(0.0)
    };
    let page_x = read(scope, "pageX");
    let page_y = read(scope, "pageY");
    let target = event_attribute(scope, event, "target")
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .and_then(|target| node_runtime_and_handle_from_object(scope, target).ok());
    let coordinates = if let Some((runtime, source)) = target {
        let point = LayoutPoint::new(read(scope, "clientX") as f32, read(scope, "clientY") as f32);
        let page_point = LayoutPoint::new(page_x as f32, page_y as f32);
        let position = match observable_event_relative_position(
            unsafe { &*runtime },
            source,
            point,
            page_point,
        ) {
            Ok(position) => position,
            Err(error) => {
                let message = v8_string(
                    scope,
                    &format!("Layout failed while resolving MouseEvent coordinates: {error}"),
                )?;
                let exception = v8::Exception::error(scope, message);
                scope.throw_exception(exception);
                return None;
            }
        };
        let fractional = event_subclass_kind(scope, event) == Some(EventSubclassKind::PointerEvent)
            && !matches!(
                event_type_string(scope, event).as_deref(),
                Some("click" | "auxclick" | "contextmenu")
            );
        let offset = |value: f32| {
            let value = f64::from(value);
            if fractional { value } else { value.round() }
        };
        [
            offset(position.offset.x),
            offset(position.offset.y),
            f64::from(position.layer.x),
            f64::from(position.layer.y),
        ]
    } else {
        // Without a layout target, offsetX/Y return the original page coordinates.
        [page_x, page_y, page_x, page_y]
    };
    let values = coordinates.map(|coordinate| v8::Number::new(scope, coordinate).into());
    let cached = v8::Array::new_with_elements(scope, &values);
    set_event_private_value(
        scope,
        event,
        MOUSE_EVENT_RELATIVE_POSITION_SLOT,
        cached.into(),
    );
    Some(cached)
}

fn mouse_event_relative_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    coordinate: MouseRelativeCoordinate,
) {
    if !event_is_mouse_event(scope, receiver) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    // Keyboard and script activation have no hit-test point. Treating the
    // missing position as the viewport origin leaks the target's displacement.
    if matches!(
        coordinate,
        MouseRelativeCoordinate::OffsetX | MouseRelativeCoordinate::OffsetY
    ) && moli_webapi::events::state::event_internal_bool_flag(
        scope,
        receiver,
        moli_webapi::events::state::EVENT_MOUSE_POSITIONLESS_SLOT,
    ) {
        rv.set_double(0.0);
        return;
    }
    if let Some(value) = mouse_event_relative_coordinates(scope, receiver)
        .and_then(|coordinates| coordinates.get_index(scope, coordinate as u32))
        .and_then(|value| value.number_value(scope))
    {
        match coordinate {
            MouseRelativeCoordinate::LayerX | MouseRelativeCoordinate::LayerY => {
                rv.set_int32(value.floor() as i32);
            }
            _ if event_subclass_kind(scope, receiver) == Some(EventSubclassKind::PointerEvent)
                && !matches!(
                    event_type_value(scope, receiver)
                        .as_ref()
                        .and_then(EventTypeKey::as_str),
                    Some("click" | "auxclick" | "contextmenu")
                ) =>
            {
                rv.set_double(value);
            }
        }
    }
}

pub(crate) fn mouse_event_offset_x_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    mouse_event_relative_getter(scope, args.this(), rv, MouseRelativeCoordinate::OffsetX);
}

pub(crate) fn mouse_event_offset_y_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    mouse_event_relative_getter(scope, args.this(), rv, MouseRelativeCoordinate::OffsetY);
}

pub(crate) fn mouse_event_layer_x_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    mouse_event_relative_getter(scope, args.this(), rv, MouseRelativeCoordinate::LayerX);
}

pub(crate) fn mouse_event_layer_y_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    mouse_event_relative_getter(scope, args.this(), rv, MouseRelativeCoordinate::LayerY);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WindowMessageTaskRunResult {
    Idle,
    Blocked,
    Completed,
}

pub(crate) fn run_current_window_message_task(
    scope: &mut v8::PinScope<'_, '_>,
    task_id: crate::page_task_queue::RendererPageWindowMessageTaskId,
    expected_target: WindowTaskTarget,
) -> WindowMessageTaskRunResult {
    let Some(host) = context_host_from_global_bridge(scope) else {
        return WindowMessageTaskRunResult::Idle;
    };
    if !host.has_pending_window_message_task(task_id) {
        return WindowMessageTaskRunResult::Idle;
    }
    if !host.window_message_target_is_materialized(expected_target) {
        return WindowMessageTaskRunResult::Blocked;
    }
    let message = host
        .take_pending_window_message_task(task_id)
        .expect("materialized Window.postMessage task must retain its local payload");
    assert_eq!(
        message.target, expected_target,
        "stable Window.postMessage task target diverged from its local payload"
    );
    dispatch_current_window_message(scope, host, message)
}

fn dispatch_current_window_message(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    message: PendingWindowMessage,
) -> WindowMessageTaskRunResult {
    let host_ptr = host as *mut PageScriptHost;
    let dispatch_scope = message.target.dispatch_scope();
    let (realm_token, target_context) = host
        .window_execution_context(scope, message.target.owner(), dispatch_scope)
        .expect("authorized Window.postMessage target must retain a materialized context");
    let scope = &mut v8::ContextScope::new(scope, target_context);
    assert_eq!(
        crate::native_bridge::current_runtime_observable_context_token(scope),
        Some(realm_token),
        "materialized Window.postMessage binding diverged from its V8 context token"
    );
    let previous_dispatch_scope = dispatch_scope.enter(scope);
    let previous_message_source = host.enter_window_message_source_scope(
        PendingWindowMessageEndpoint::from_dispatch_scope(message.target.dispatch_scope()),
    );
    let outcome = dispatch_window_message_in_current_target_context(scope, host_ptr, host, message);
    host.restore_window_message_source_scope(previous_message_source);
    if outcome == WindowMessageDispatchOutcome::Dispatched {
        // Promise reactions created by a message listener belong to the
        // target Window. Keep that owner scope active through the task's
        // microtask checkpoint, then restore the interrupted scope.
        dispatch_scope.defer_restore(scope, previous_dispatch_scope);
    } else {
        dispatch_scope.restore(scope, previous_dispatch_scope);
    }
    WindowMessageTaskRunResult::Completed
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowMessageDispatchOutcome {
    Consumed,
    Dispatched,
}

fn dispatch_window_message_in_current_target_context(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    host: &mut PageScriptHost,
    message: PendingWindowMessage,
) -> WindowMessageDispatchOutcome {
    let target_endpoint =
        PendingWindowMessageEndpoint::from_dispatch_scope(message.target.dispatch_scope());
    let source_window = message
        .source_window
        .as_ref()
        .map(|window| v8::Local::new(scope, window));
    let target_origin = window_message_endpoint_origin(host, target_endpoint);
    if !target_origin.as_deref().is_some_and(|target_origin| {
        target_origin_matches(message.intended_target_origin.as_deref(), target_origin)
    }) {
        if moli_trace::window_message_trace_enabled() {
            tracing::info!(
                target: "moli_window_message_trace",
                target = ?message.target,
                source = ?message.source,
                source_origin = %message.origin,
                target_origin = ?target_origin,
                intended_target_origin = ?message.intended_target_origin,
                stage = "post_message_target_origin_rejected_at_dispatch",
            );
        }
        host.retire_transferred_window_message_ports(&message);
        return WindowMessageDispatchOutcome::Consumed;
    }

    let target_security = message
        .data
        .requires_runtime_message_security()
        .then(|| window_message_endpoint_security(host, target_endpoint))
        .flatten();
    if window_message_requires_messageerror(&message, target_security.as_ref()) {
        if moli_trace::window_message_trace_enabled() {
            tracing::info!(
                target: "moli_window_message_trace",
                target = ?message.target,
                source = ?message.source,
                origin = %message.origin,
                target_origin = ?target_origin,
                event = "messageerror",
                stage = "post_message_dispatch",
            );
        }
        dispatch_window_message_event(
            scope,
            host_ptr,
            host,
            target_endpoint,
            message.source,
            source_window,
            "messageerror",
            v8::null(scope).into(),
            &message.origin,
            v8::Array::new(scope, 0),
        );
        host.retire_transferred_window_message_ports(&message);
        return WindowMessageDispatchOutcome::Dispatched;
    }
    if let Some((handle, violation)) = window_message_wasm_eval_csp_violation(host, &message) {
        if moli_trace::window_message_trace_enabled() {
            tracing::info!(
                target: "moli_window_message_trace",
                target = ?message.target,
                source = ?message.source,
                origin = %message.origin,
                child_handle = ?handle,
                blocked_uri = violation.blocked_uri.as_str(),
                stage = "post_message_wasm_eval_csp_blocked",
            );
        }
        host.dispatch_child_content_security_policy_violation_event_best_effort(
            scope, handle, &violation,
        );
        host.retire_transferred_window_message_ports(&message);
        return WindowMessageDispatchOutcome::Consumed;
    }
    let deserialized = crate::context_bootstrap::structured_deserialize_value_for_message_event(
        scope,
        &message.data,
    );
    let Some((data, ports)) = deserialized else {
        if moli_trace::window_message_trace_enabled() {
            tracing::info!(
                target: "moli_window_message_trace",
                target = ?message.target,
                source = ?message.source,
                origin = %message.origin,
                event = "messageerror",
                stage = "post_message_deserialize_failed",
            );
        }
        dispatch_window_message_event(
            scope,
            host_ptr,
            host,
            target_endpoint,
            message.source,
            source_window,
            "messageerror",
            v8::null(scope).into(),
            &message.origin,
            v8::Array::new(scope, 0),
        );
        host.retire_transferred_window_message_ports(&message);
        return WindowMessageDispatchOutcome::Dispatched;
    };
    if moli_trace::window_message_trace_enabled() {
        tracing::info!(
            target: "moli_window_message_trace",
            target = ?message.target,
            source = ?message.source,
            origin = %message.origin,
            target_origin = ?target_origin,
            event = "message",
            stage = "post_message_dispatch",
        );
    }
    dispatch_window_message_event(
        scope,
        host_ptr,
        host,
        target_endpoint,
        message.source,
        source_window,
        "message",
        data,
        &message.origin,
        ports,
    );
    WindowMessageDispatchOutcome::Dispatched
}

fn window_message_endpoint_origin(
    host: &PageScriptHost,
    endpoint: PendingWindowMessageEndpoint,
) -> Option<String> {
    match endpoint {
        PendingWindowMessageEndpoint::TopWindow => Some(host.main_document_origin()),
        PendingWindowMessageEndpoint::ChildWindow(handle) => {
            host.child_browsing_context_target_origin(handle)
        }
        PendingWindowMessageEndpoint::LightweightPopup(popup_id) => {
            host.lightweight_popup_origin(popup_id)
        }
    }
}

fn window_message_endpoint_security(
    host: &mut PageScriptHost,
    endpoint: PendingWindowMessageEndpoint,
) -> Option<crate::context_bootstrap::RuntimeMessageSourceSecurity> {
    let dispatch = match endpoint {
        PendingWindowMessageEndpoint::TopWindow => OwnerDispatchScope::Top,
        PendingWindowMessageEndpoint::ChildWindow(handle) => OwnerDispatchScope::Child(handle),
        PendingWindowMessageEndpoint::LightweightPopup(id) => {
            OwnerDispatchScope::LightweightPopup(id)
        }
    };
    host.window_message_source_security(dispatch)
}

fn window_message_requires_messageerror(
    message: &PendingWindowMessage,
    target: Option<&crate::context_bootstrap::RuntimeMessageSourceSecurity>,
) -> bool {
    let Some(target) = target else {
        return false;
    };
    !crate::context_bootstrap::runtime_message_allowed_for_target(&message.data, target)
}

fn window_message_wasm_eval_csp_violation(
    host: &PageScriptHost,
    message: &PendingWindowMessage,
) -> Option<(DomHandle, DocumentContentSecurityPolicyViolation)> {
    if !message.data.metadata.contains_wasm_module {
        return None;
    }
    let PendingWindowMessageEndpoint::ChildWindow(handle) =
        PendingWindowMessageEndpoint::from_dispatch_scope(message.target.dispatch_scope())
    else {
        return None;
    };
    host.child_wasm_eval_csp_violation(handle)
        .map(|violation| (handle, violation))
}

fn dispatch_window_message_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    host: &mut PageScriptHost,
    target: PendingWindowMessageEndpoint,
    source_identity: PendingWindowMessageSource,
    source_window: Option<v8::Local<'s, v8::Object>>,
    event_type: &str,
    data: v8::Local<'s, v8::Value>,
    origin: &str,
    ports: v8::Local<'s, v8::Array>,
) {
    let source_endpoint = source_identity.endpoint();
    // Retained local Windows preserve their accepted proxy. Other local
    // sources must still match their accepting owner: an endpoint can be
    // reused by a successor Window.
    let source: v8::Local<'_, v8::Value> = match source_window {
        Some(window) => {
            // Navigation can leave the accepted stable proxy detached until
            // its successor LocalWindow is first observed. MessageEvent.source
            // is itself such an observation; its properties must work before
            // a listener happens to read iframe.contentWindow.
            if let PendingWindowMessageEndpoint::ChildWindow(handle) = source_endpoint
                && host.child_browsing_context_is_live(handle)
                && host.child_window_proxy_is_current(scope, handle, window)
                && window
                    .get_creation_context(scope)
                    .and_then(|context| {
                        host.window_execution_context_identity_for_access_check(context)
                    })
                    .is_none_or(|identity| {
                        !host.window_execution_context_identity_is_current(identity)
                    })
                && let Err(error) = host.ensure_prebootstrapped_child_default_context(scope, handle)
            {
                tracing::warn!(%error, "failed to attach the accepted message source WindowProxy");
            }
            window.into()
        }
        None if !host.window_execution_context_owner_is_current(
            source_identity.owner(),
            source_endpoint.dispatch_scope(),
        ) =>
        {
            v8::null(scope).into()
        }
        None => match source_endpoint {
            PendingWindowMessageEndpoint::TopWindow => {
                top_window_message_source_for_target(scope, host, target)
                    .unwrap_or_else(|| v8::null(scope).into())
            }
            PendingWindowMessageEndpoint::ChildWindow(handle) => {
                child_window_message_source(scope, host, handle)
                    .map(Into::into)
                    .unwrap_or_else(|| v8::null(scope).into())
            }
            PendingWindowMessageEndpoint::LightweightPopup(popup_id) => host
                .lightweight_popup_window(scope, popup_id)
                .map(Into::into)
                .unwrap_or_else(|| v8::null(scope).into()),
        },
    };

    let event_name = event_type;
    let Some(event) = crate::context_bootstrap::construct_original_message_event(
        scope,
        event_type,
        data,
        origin,
        &[],
        source,
        ports,
    ) else {
        return;
    };
    mark_event_trusted(scope, event);

    match target {
        PendingWindowMessageEndpoint::TopWindow => {
            let _previous_active_child = enter_active_child_window_scope(scope, None);
            let _previous_active_popup = enter_top_level_lightweight_popup_scope(scope);
            let _ = host.dispatch_public_event_best_effort(
                scope,
                host_ptr,
                EventTargetHandle::Window,
                event,
                "window message event",
            );
        }
        PendingWindowMessageEndpoint::ChildWindow(handle) => {
            host.dispatch_child_window_event(scope, handle, event_name, event);
        }
        PendingWindowMessageEndpoint::LightweightPopup(popup_id) => {
            host.dispatch_lightweight_popup_window_event(scope, popup_id, event_name, event);
        }
    }
}

fn top_window_message_source_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &PageScriptHost,
    target: PendingWindowMessageEndpoint,
) -> Option<v8::Local<'s, v8::Value>> {
    let PendingWindowMessageEndpoint::ChildWindow(handle) = target else {
        return host
            .page_default_context(scope)
            .map(|context| context.global(scope).into());
    };
    let top = host.child_browsing_context_top_window_for_current_realm(scope, handle);
    if moli_trace::window_message_trace_enabled() {
        tracing::info!(
            target: "moli_window_message_trace",
            handle = handle.index(),
            relation_found = top.is_some(),
            top_is_target_global = top.is_some_and(|top| {
                top.strict_equals(scope.get_current_context().global(scope).into())
            }),
            stage = "top_window_message_source_resolved",
        );
    }
    top.map(Into::into)
}

fn child_window_message_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    host.child_browsing_context_window_proxy_for_accessing_context(scope, handle)
}

fn collect_timer_extra_args(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Vec<v8::Global<v8::Value>> {
    (2..args.length())
        .map(|i| v8::Global::new(scope, args.get(i)))
        .collect()
}

pub(crate) fn mouse_event_view_scroll_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    view: v8::Local<'s, v8::Object>,
) -> (f64, f64) {
    let Some(target) = view.get_creation_context(scope) else {
        return (0.0, 0.0);
    };
    let current = scope.get_current_context();
    let entered = v8::Local::new(scope, scope.get_entered_or_microtask_context());
    if !crate::native_bridge::window_contexts_allow_access(scope, current, target)
        || !crate::native_bridge::window_contexts_allow_access(scope, entered, target)
    {
        return (0.0, 0.0);
    }
    (scroll_x(scope, view), scroll_y(scope, view))
}

/// Platform input supplies target-frame client coordinates. Sample that
/// Window's scroll at first dispatch, including for pointers with no UI view.
pub(crate) fn sample_input_event_page_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
) {
    use moli_webapi::events::state::{define_event_property, event_attribute};

    let Some(context) = crate::native_bridge::node_relevant_context(scope, target)
        .or_else(|| target.get_creation_context(scope))
    else {
        return;
    };
    let view = context.global(scope);
    for (client, page, scroll) in [
        ("clientX", "pageX", scroll_x(scope, view)),
        ("clientY", "pageY", scroll_y(scope, view)),
    ] {
        if let Some(value) =
            event_attribute(scope, event, client).and_then(|value| value.number_value(scope))
        {
            let page_point = v8::Number::new(scope, value + scroll);
            define_event_property(scope, event, page, page_point.into());
        }
    }
}

fn scroll_x<'s>(scope: &mut v8::PinScope<'s, '_>, global: v8::Local<'s, v8::Object>) -> f64 {
    get_private_value(scope, global, WINDOW_SCROLL_X_SLOT)
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0)
}

fn scroll_y<'s>(scope: &mut v8::PinScope<'s, '_>, global: v8::Local<'s, v8::Object>) -> f64 {
    get_private_value(scope, global, WINDOW_SCROLL_Y_SLOT)
        .and_then(|value| value.number_value(scope))
        .unwrap_or(0.0)
}

fn set_scroll_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    x: f64,
    y: f64,
) -> bool {
    if scroll_x(scope, global) == x && scroll_y(scope, global) == y {
        return false;
    }
    let scroll_x = v8::Number::new(scope, x);
    set_private_value(scope, global, WINDOW_SCROLL_X_SLOT, scroll_x.into());
    let scroll_y = v8::Number::new(scope, y);
    set_private_value(scope, global, WINDOW_SCROLL_Y_SLOT, scroll_y.into());
    true
}

pub(crate) fn dispatch_document_event_for_handle(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    event_type: &str,
) -> bool {
    let runtime = unsafe { &mut *host_ptr };
    let (bubbles, cancelable) = super::host::host_event_defaults(event_type);
    let Some(event) = construct_native_event(
        scope,
        event_type,
        EventInit {
            bubbles,
            cancelable,
            composed: false,
        },
    ) else {
        return false;
    };
    // A listener exception is reported by the public-dispatch boundary, but
    // does not mean that the Document or event target disappeared. The
    // rendering update must still continue its pending event list and finish
    // the host-task checkpoint.
    let _ = runtime.dispatch_public_event_best_effort(
        scope,
        host_ptr,
        EventTargetHandle::Node(document_handle),
        event,
        "rendering-update document event",
    );
    true
}

fn parse_timer_delay_ms<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    prefix: &'static str,
) -> u32 {
    webidl::timer_milliseconds_arg(scope, args, 1, prefix)
}

pub(crate) fn build_window_idle_deadline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    did_timeout: bool,
    deadline_ms: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    moli_webapi::idle_deadline::install_runtime(
        scope,
        moli_webapi::idle_deadline::IdleDeadlineRuntime {
            pending_work_budget: idle_deadline_pending_work_budget,
        },
    );
    moli_webapi::idle_deadline::build(scope, deadline_ms, did_timeout)
}

pub(crate) fn current_time_ms() -> f64 {
    moli_time::monotonic_epoch_millis()
}

fn dom_handle_from_marker_value(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<crate::document_runtime::DomHandle> {
    if let Ok(big) = v8::Local::<v8::BigInt>::try_from(value) {
        let (index, lossless) = big.u64_value();
        return lossless.then(|| crate::document_runtime::DomHandle::new(index as usize));
    }
    value
        .number_value(scope)
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| crate::document_runtime::DomHandle::new(value as usize))
}

fn native_event_target_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<*mut PageScriptHost> {
    // A Node retains its function/prototype realm across adoption. Resolve its
    // native owner after conversion, since an options getter can move it again.
    crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, receiver)
        .ok()
        .map(|(host, _)| host)
}

// The public operation resolves native aliases once. DOM/Window keep their
// existing handle identity and dispatcher; object-backed fixed dispatch targets
// do not replace a DOM propagation target or its per-listener retargeting.
// A wrapper retained by an opener may now represent a node in a popup.
fn event_target_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<*mut PageScriptHost> {
    if crate::web_api_interfaces::Node::is_instance(scope, receiver)
        && let Ok((host, _)) = node_runtime_and_handle_from_object_or_detached(scope, receiver)
    {
        return Some(host);
    }
    context_host_ptr_from_global_bridge(scope)
}

fn event_target_handle_from_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    host_ptr: *mut PageScriptHost,
    host: &PageScriptHost,
) -> Option<EventTargetHandle> {
    let global = scope.get_current_context().global(scope);
    if this.strict_equals(global.into()) {
        return Some(EventTargetHandle::Window);
    }
    if context_host_ptr_from_window_object(scope, this) == Some(host_ptr) {
        return Some(EventTargetHandle::Window);
    }

    if let Some(handle) =
        crate::native_bridge::document::detached_native_handle_for_runtime(scope, host_ptr, this)
    {
        return Some(EventTargetHandle::Node(handle));
    }
    if let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, this)
        && runtime_ptr == host_ptr
        && host.dom_host().node(handle).is_some()
    {
        return Some(EventTargetHandle::Node(handle));
    }

    None
}

fn child_window_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    // A borrowed method can receive another realm's global Window as well as a
    // bridge wrapper. Check its native brand, independent of the callee realm.
    if !crate::web_api_interfaces::Window::is_instance(scope, object) {
        return None;
    }
    object_child_window_handle(scope, object)
}

fn object_child_window_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    get_private_value(scope, object, WINDOW_CHILD_CONTEXT_HANDLE_SLOT)
        .and_then(|value| dom_handle_from_marker_value(scope, value))
}

fn window_message_endpoint_from_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<PendingWindowMessageEndpoint> {
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, object) {
        return Some(PendingWindowMessageEndpoint::LightweightPopup(popup_id));
    }
    let global = scope.get_current_context().global(scope);
    if object.strict_equals(global.into()) {
        return Some(
            object_child_window_handle(scope, object)
                .map(PendingWindowMessageEndpoint::ChildWindow)
                .unwrap_or(PendingWindowMessageEndpoint::TopWindow),
        );
    }
    if let Some(context) = object.get_creation_context(scope)
        && object.strict_equals(context.global(scope).into())
        && let Some(host) = crate::util::context_host_ptr_from_context_slot(context)
        && let Some(identity) =
            unsafe { &*host }.window_execution_context_identity_for_access_check(context)
    {
        return Some(PendingWindowMessageEndpoint::from_dispatch_scope(
            identity.dispatch_scope(),
        ));
    }

    if let Some(popup_id) = crate::native_bridge::cross_origin_lightweight_popup_id(scope, object) {
        return Some(PendingWindowMessageEndpoint::LightweightPopup(popup_id));
    }

    if get_private_value(scope, object, TOP_WINDOW_MESSAGE_ENDPOINT_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
        || crate::native_bridge::is_cross_origin_top_window_proxy(scope, object)
    {
        return Some(PendingWindowMessageEndpoint::TopWindow);
    }

    if let Some(child_handle) = object_child_window_handle(scope, object) {
        return Some(PendingWindowMessageEndpoint::ChildWindow(child_handle));
    }

    // A cross-origin parent can be the real top WindowProxy. Borrowing a
    // child's postMessage must still resolve the receiver's native identity,
    // independently of the function's current realm.
    let context = object.get_creation_context(scope)?;
    if object.strict_equals(context.global(scope).into()) {
        let host_ptr = crate::util::context_host_ptr_from_context_slot(context)?;
        let host = unsafe { &*host_ptr };
        let identity = host.window_execution_context_identity_for_access_check(context)?;
        if identity.dispatch_scope() == OwnerDispatchScope::Top
            && host.window_execution_context_identity_is_current(identity)
        {
            return Some(PendingWindowMessageEndpoint::TopWindow);
        }
    }
    None
}

fn current_window_message_source_identity(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
    endpoint: PendingWindowMessageEndpoint,
) -> Option<(
    PendingWindowMessageEndpoint,
    WindowExecutionContextOwner,
    RuntimeObservableContextToken,
)> {
    let dispatch_scope = endpoint.dispatch_scope();
    let owner = host.current_window_execution_context_owner(dispatch_scope)?;
    let (realm_token, _) = host.window_execution_context(scope, owner, dispatch_scope)?;
    Some((endpoint, owner, realm_token))
}

fn incumbent_related_page_message_source(
    scope: &mut v8::PinScope<'_, '_>,
    target_host: *mut PageScriptHost,
) -> Option<(
    (
        PendingWindowMessageEndpoint,
        WindowExecutionContextOwner,
        RuntimeObservableContextToken,
    ),
    crate::context_bootstrap::RuntimeMessageSourceSecurity,
    v8::Global<v8::Object>,
)> {
    let context = scope.get_incumbent_context()?;
    let source_host = crate::util::context_host_ptr_from_context_slot(context)?;
    if source_host == target_host {
        return None;
    }
    let host = unsafe { &mut *source_host };
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    if !host.window_execution_context_identity_is_current(identity) {
        return None;
    }
    let endpoint = PendingWindowMessageEndpoint::from_dispatch_scope(identity.dispatch_scope());
    let security = window_message_endpoint_security(host, endpoint)?;
    // MessageEvent.source is the default-world WindowProxy even when the
    // incumbent script executes in an isolated world of that Window.
    let (_, context) =
        host.window_execution_context(scope, identity.owner(), identity.dispatch_scope())?;
    let window = context.global(scope);
    Some((
        (endpoint, identity.owner(), identity.realm_token()),
        security,
        v8::Global::new(scope, window),
    ))
}

fn incumbent_window_message_source_identity(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
) -> Option<(
    PendingWindowMessageEndpoint,
    WindowExecutionContextOwner,
    RuntimeObservableContextToken,
)> {
    let context = scope.get_incumbent_context()?;
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    if !host.window_execution_context_identity_is_current(identity) {
        return None;
    }
    let endpoint = match identity.dispatch_scope() {
        OwnerDispatchScope::Top => PendingWindowMessageEndpoint::TopWindow,
        OwnerDispatchScope::Child(handle) => PendingWindowMessageEndpoint::ChildWindow(handle),
        OwnerDispatchScope::LightweightPopup(id) => {
            PendingWindowMessageEndpoint::LightweightPopup(id)
        }
    };
    Some((endpoint, identity.owner(), identity.realm_token()))
}

fn idle_deadline_pending_work_budget<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deadline: v8::Local<'s, v8::Object>,
) -> Option<Duration> {
    deadline
        .get_creation_context(scope)
        .and_then(context_host_ptr_from_context_slot)
        .and_then(|host_ptr| unsafe { &*host_ptr }.next_idle_period_work_deadline())
        .map(|pending| pending.saturating_duration_since(Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_bridge::element::iframe_width_attribute_viewport_width;
    use crate::structured_clone::{
        RuntimeMessageAgentCluster, StructuredCloneMetadata, V8StructuredClonePayload,
    };

    #[test]
    fn iframe_width_attribute_uses_html_dimension_rules() {
        assert_eq!(iframe_width_attribute_viewport_width("640"), Some(640.0));
        assert_eq!(iframe_width_attribute_viewport_width("1.5"), Some(1.0));
        assert_eq!(iframe_width_attribute_viewport_width("  +24px"), Some(24.0));
        assert_eq!(iframe_width_attribute_viewport_width("0"), None);
        assert_eq!(iframe_width_attribute_viewport_width("abc"), None);
        assert_eq!(
            iframe_width_attribute_viewport_width("50%"),
            Some(moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE.inner_width / 2.0)
        );
    }

    #[test]
    fn wasm_module_window_message_requires_same_origin_delivery() {
        let owner = crate::native_bridge::WindowExecutionContextOwner::Frame(
            crate::frame_owner_model::LocalWindowId(1),
        );
        let endpoint = PendingWindowMessageEndpoint::TopWindow;
        let mut data = V8StructuredClonePayload::default();
        data.metadata = StructuredCloneMetadata {
            contains_wasm_module: true,
            origin_check_required: true,
            locked_to_sender_agent_cluster: true,
            sender_agent_cluster: Some(RuntimeMessageAgentCluster::WindowOrDedicatedWorker),
            sender_origin: Some("https://sender.test".to_owned()),
            sender_opaque_origin: None,
        };
        let message = PendingWindowMessage {
            target: WindowTaskTarget::new(endpoint.dispatch_scope(), owner),
            source_window: None,
            source: PendingWindowMessageSource::new(
                endpoint,
                owner,
                crate::native_bridge::RuntimeObservableContextToken::from_raw(1),
            ),
            data,
            origin: "https://sender.test".to_owned(),
            intended_target_origin: None,
        };

        assert!(!window_message_requires_messageerror(
            &message,
            Some(
                &crate::context_bootstrap::RuntimeMessageSourceSecurity::window(
                    "https://sender.test".to_owned(),
                    None
                )
            ),
        ));
        assert!(window_message_requires_messageerror(
            &message,
            Some(
                &crate::context_bootstrap::RuntimeMessageSourceSecurity::window(
                    "https://receiver.test".to_owned(),
                    None
                )
            ),
        ));
        assert!(!window_message_requires_messageerror(&message, None));

        let non_wasm = PendingWindowMessage {
            data: V8StructuredClonePayload::default(),
            ..message
        };
        assert!(!window_message_requires_messageerror(
            &non_wasm,
            Some(
                &crate::context_bootstrap::RuntimeMessageSourceSecurity::window(
                    "https://receiver.test".to_owned(),
                    None
                )
            ),
        ));
    }
}
