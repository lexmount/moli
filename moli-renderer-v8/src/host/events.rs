use super::*;
use crate::event_type::{
    EventType, EventTypeKey, trusted_legacy_event_type, with_legacy_event_type,
};
use crate::native_bridge::IsolatedWindowWorldId;
use crate::{
    context_bootstrap::{
        CHILD_BROWSING_CONTEXT_HANDLE_SLOT, EventHandlerType,
        apply_before_unload_event_handler_return_value, apply_event_handler_return_value,
        clear_event_composed_path, error_event_handler_arguments,
        event_target_dispatch::finish_dispatch, mark_event_trusted, set_event_composed_path,
        set_event_source_value,
    },
    dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT,
    util::{get_private_object, get_private_value, serialize_v8_iter_array},
    v8_execution_watchdog::V8ExecutionWatchdog,
};
use moli_webapi::events::subclasses::error::construct_original_error_event;
use moli_webapi::events::{
    construct_native_event_with_type,
    init::EventInit,
    state::{define_event_property, set_event_target},
};
use smallvec::SmallVec;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use moli_webapi::events::value::construct_native_animation_playback_event;
use moli_webapi_declare::WebApiObject;
mod registry;
use registry::ListenerKind;
pub(crate) use registry::{HandlerValue, HostEventTargetRegistry, ListenerTarget};

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct HostAnimationEventInitDeclaration<'scope> {
    bubbles: bool,
    cancelable: bool,
    animation_name: v8::Local<'scope, v8::String>,
    elapsed_time: f64,
    pseudo_element: v8::Local<'scope, v8::String>,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct HostTransitionEventInitDeclaration<'scope> {
    bubbles: bool,
    cancelable: bool,
    property_name: v8::Local<'scope, v8::String>,
    elapsed_time: f64,
    pseudo_element: v8::Local<'scope, v8::String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListenerFilter {
    Capturing,
    Bubbling,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchStatus {
    Continue,
    StopPropagation,
    StopImmediate,
}

#[derive(Clone, Debug)]
pub(crate) struct UncompiledEventHandler {
    // The handler keeps the source from its last attribute change. Its target
    // already owns the handler state; adopting the source element must not
    // make a Window read that element's new attribute or node Document.
    pub(crate) source: std::sync::Arc<crate::dom::native::DomStringValue>,
    pub(crate) source_location: std::sync::Arc<crate::dom::native::SourceLocation>,
    pub(crate) csp_admission: EventHandlerCspAdmission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventHandlerCspAdmission {
    // Prebuilt DOM snapshots and unmodeled document owners have not run CSP
    // admission. Keep their existing compilation-time check until that happens.
    Pending,
    Allowed,
}

impl UncompiledEventHandler {
    pub(crate) fn from_attribute(
        dom_host: &crate::dom::native::DomHost,
        owner: DomHandle,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> Option<Self> {
        let name = crate::native_bridge::element::event_handler_content_attribute_name(
            event_type.as_str()?,
        )?;
        let source = dom_host
            .dom()
            .get_attribute_ns_dom_string_value(owner, None, &name)?;
        Some(Self {
            source: std::sync::Arc::new(source),
            source_location: Self::attribute_source_location(dom_host, owner, &name)
                .unwrap_or_else(|| Self::document_source_location(dom_host, owner)),
            csp_admission: EventHandlerCspAdmission::Pending,
        })
    }

    fn attribute_source_location(
        dom_host: &crate::dom::native::DomHost,
        owner: DomHandle,
        name: &str,
    ) -> Option<std::sync::Arc<crate::dom::native::SourceLocation>> {
        dom_host
            .node(owner)
            .and_then(crate::dom::native::Node::as_element)
            .and_then(|element| element.attribute_source_location("", name))
            .cloned()
    }

    fn document_source_location(
        dom_host: &crate::dom::native::DomHost,
        owner: DomHandle,
    ) -> std::sync::Arc<crate::dom::native::SourceLocation> {
        let resource_name = dom_host
            .owner_document_handle(owner)
            .and_then(|document| dom_host.document_url_for_handle(document))
            .map_or("", url::Url::as_str);
        std::sync::Arc::new(crate::dom::native::SourceLocation::new(resource_name, 1, 1))
    }

    pub(crate) fn capture_source_location(
        scope: &mut v8::PinScope<'_, '_>,
        dom_host: &crate::dom::native::DomHost,
        owner: DomHandle,
        name: &str,
    ) -> std::sync::Arc<crate::dom::native::SourceLocation> {
        if let Some(location) = Self::attribute_source_location(dom_host, owner, name) {
            return location;
        }
        // Borrowing a DOM binding can enter another realm before these steps.
        // Capture the triggering script in its incumbent realm so V8 does not
        // filter its frames against the binding realm's security token.
        let context = scope
            .get_incumbent_context()
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, context);
        let frame = v8::StackTrace::current_stack_trace(scope, 1)
            .filter(|stack| stack.get_frame_count() != 0)
            .and_then(|stack| stack.get_frame(scope, 0));
        if let Some(frame) = frame
            && let Some(resource_name) = frame.get_script_name_or_source_url(scope)
        {
            let resource_name = resource_name.to_rust_string_lossy(scope);
            if !resource_name.is_empty() {
                return std::sync::Arc::new(crate::dom::native::SourceLocation::new(
                    resource_name,
                    u64::try_from(frame.get_line_number()).unwrap_or(0),
                    u64::try_from(frame.get_column()).unwrap_or(0),
                ));
            }
        }
        Self::document_source_location(dom_host, owner)
    }
}

struct EventCallbackView<'s> {
    receiver: v8::Local<'s, v8::Value>,
    event: v8::Local<'s, v8::Object>,
}

fn event_callback_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
    callback: &crate::native_bridge::PreparedEventCallback,
    receiver: v8::Local<'s, v8::Value>,
    event: v8::Local<'s, v8::Object>,
) -> Option<EventCallbackView<'s>> {
    let context = callback.relevant_context(scope);
    let scope = &mut v8::ContextScope::new(scope, context);
    let catch = std::pin::pin!(v8::TryCatch::new(scope));
    let scope = &mut catch.init();
    let node_context = if let EventTargetHandle::Node(node) = target {
        Some(unsafe { &*host_ptr }.node_event_execution_context(scope, node)?)
    } else {
        None
    };
    let window = node_context
        .map(|context| context.global(scope))
        .or_else(|| v8::Local::<v8::Object>::try_from(receiver).ok());
    if let Some(window) = window {
        match crate::native_bridge::window_event_access(scope, window, context) {
            crate::native_bridge::WindowEventAccess::Retired
            | crate::native_bridge::WindowEventAccess::Denied => return None,
            crate::native_bridge::WindowEventAccess::Allowed
            | crate::native_bridge::WindowEventAccess::Unmanaged => {}
        }
    }
    let values = if let Some(node_context) = node_context {
        crate::context_bootstrap::node_event_callback_values(
            scope,
            receiver,
            event,
            node_context,
            context,
        )
    } else {
        crate::context_bootstrap::event_callback_values(scope, receiver, event, context)
    };
    if scope.exception().is_some() {
        return None;
    }
    let (receiver, event) = values?;
    Some(EventCallbackView { receiver, event })
}

pub(crate) fn invoke_prepared_event_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    invocation_target_in_shadow_tree: bool,
    event_type: &(impl EventTypeKey + ?Sized),
    callback_name: &str,
    callback: crate::native_bridge::PreparedEventCallback,
    target: EventTargetHandle,
    event: v8::Local<'s, v8::Object>,
    arguments: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Global<v8::Value>> {
    if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope) {
        return None;
    }
    let receiver = event_target_receiver(scope, host_ptr, target, event);
    let has_event_argument = arguments.len() == 1 && arguments[0].strict_equals(event.into());
    let (receiver, event) = {
        let context = callback.relevant_context(scope);
        let scope = &mut v8::ContextScope::new(scope, context);
        let catch = std::pin::pin!(v8::TryCatch::new(scope));
        let scope = &mut catch.init();
        // The current native ownerDocument supplies a Node's execution
        // context. Its wrapper can have been created in another Window or
        // adopted there, and an inert Document need not have a frame.
        let node_context = if let EventTargetHandle::Node(node) = target {
            Some(unsafe { &*host_ptr }.node_event_execution_context(scope, node)?)
        } else {
            None
        };
        let window = node_context
            .map(|context| context.global(scope))
            .or_else(|| v8::Local::<v8::Object>::try_from(receiver).ok());
        if let Some(window) = window {
            match crate::native_bridge::window_event_access(scope, window, context) {
                crate::native_bridge::WindowEventAccess::Retired => return None,
                crate::native_bridge::WindowEventAccess::Denied => {
                    let exception = crate::context_bootstrap::new_dom_exception_value(
                        scope,
                        "Blocked an event listener from accessing a cross-origin target.",
                        "SecurityError",
                    );
                    return Some(v8::Global::new(scope, exception));
                }
                crate::native_bridge::WindowEventAccess::Allowed
                | crate::native_bridge::WindowEventAccess::Unmanaged => {}
            }
        }
        let projection = if let Some(node_context) = node_context {
            crate::context_bootstrap::node_event_callback_values(
                scope,
                receiver,
                event,
                node_context,
                context,
            )
        } else {
            crate::context_bootstrap::event_callback_values(scope, receiver, event, context)
        };
        if let Some(exception) = scope.exception() {
            return Some(v8::Global::new(scope, exception));
        }
        projection?
    };
    // Window.onerror's five arguments are JS values, not an Event conversion.
    let event_arguments = [event.into()];
    let arguments = if has_event_argument {
        &event_arguments
    } else {
        arguments
    };
    let _dom_debugger_pause = unsafe { &*host_ptr }
        .schedule_dom_debugger_event_listener_pause_for_target(event_type, target);
    invoke_prepared_event_callback_with_receiver(
        scope,
        event_type,
        callback_name,
        callback,
        receiver,
        (!invocation_target_in_shadow_tree).then_some(event),
        arguments,
    )
}

fn invoke_prepared_event_callback_with_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &(impl EventTypeKey + ?Sized),
    callback_name: &str,
    callback: crate::native_bridge::PreparedEventCallback,
    receiver: v8::Local<'s, v8::Value>,
    current_event: Option<v8::Local<'s, v8::Object>>,
    arguments: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Global<v8::Value>> {
    let callback_host = callback.relevant_host();
    let relevant_context = callback.relevant_context(scope);
    let relevant_identity = callback.relevant_identity();
    let invocation = callback
        .invocation(scope, receiver, arguments, current_event)
        .with_execution_context_currentness(callback_host, relevant_identity);
    crate::script_execution::with_callback_scope(scope, |scope| {
        CallbackInvoker::invoke_event_and_then(
            scope,
            "event listener",
            "host event listener threw",
            crate::exception_reporting::CallbackExceptionLogLevel::Debug,
            callback_name,
            invocation,
            |scope, outcome| match outcome {
                CallbackInvocationOutcome::Returned(value) => Some(value),
                CallbackInvocationOutcome::Threw(report) => {
                    report_event_callback_exception(
                        scope,
                        callback_host,
                        relevant_context,
                        event_type,
                        relevant_identity,
                        None,
                        &report,
                    );
                    None
                }
                CallbackInvocationOutcome::Retired => None,
            },
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn invoke_prepared_before_unload_event_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
    invocation_target_in_shadow_tree: bool,
    event_type: &(impl EventTypeKey + ?Sized),
    callback_name: &str,
    callback: crate::native_bridge::PreparedEventCallback,
    event: v8::Local<'s, v8::Object>,
) {
    let receiver = event_target_receiver(scope, host_ptr, target, event);
    let Some(view) = event_callback_view(scope, host_ptr, target, &callback, receiver, event)
    else {
        return;
    };
    let _dom_debugger_pause = unsafe { &*host_ptr }
        .schedule_dom_debugger_event_listener_pause_for_target(event_type, target);
    let callback_host = callback.relevant_host();
    let relevant_context = callback.relevant_context(scope);
    let relevant_identity = callback.relevant_identity();
    let arguments = [view.event.into()];
    let invocation = callback
        .invocation(
            scope,
            view.receiver,
            &arguments,
            (!invocation_target_in_shadow_tree).then_some(view.event),
        )
        .with_execution_context_currentness(callback_host, relevant_identity);
    crate::script_execution::with_callback_scope(scope, |scope| {
        CallbackInvoker::invoke_event_and_convert(
            scope,
            "event listener",
            "host event listener threw",
            crate::exception_reporting::CallbackExceptionLogLevel::Debug,
            callback_name,
            invocation,
            convert_before_unload_event_handler_result,
            |scope, outcome| match outcome {
                CallbackInvocationOutcome::Returned(value) => {
                    let value = v8::Local::new(scope, value);
                    if value.is_null_or_undefined() {
                        return;
                    }
                    let value = v8::Local::<v8::String>::try_from(value)
                        .expect("the beforeunload callback result was converted to DOMString");
                    apply_before_unload_event_handler_return_value(scope, event, value);
                }
                CallbackInvocationOutcome::Threw(report) => {
                    report_event_callback_exception(
                        scope,
                        callback_host,
                        relevant_context,
                        event_type,
                        relevant_identity,
                        None,
                        &report,
                    );
                }
                CallbackInvocationOutcome::Retired => {}
            },
        )
    });
}

fn convert_before_unload_event_handler_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Global<v8::Value>,
) -> CallbackInvocationOutcome {
    let local = v8::Local::new(scope, &value);
    if local.is_null_or_undefined() {
        return CallbackInvocationOutcome::Returned(value);
    }
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    match local.to_string(&scope) {
        Some(value) => {
            let value: v8::Local<v8::Value> = value.into();
            CallbackInvocationOutcome::Returned(v8::Global::new(&scope, value))
        }
        None if scope.has_caught() => {
            let exception = scope.exception();
            let message = scope.message();
            let stack_trace = scope.stack_trace();
            CallbackInvocationOutcome::Threw(Box::new(build_event_handler_exception_report(
                &mut scope,
                exception,
                message,
                stack_trace,
            )))
        }
        None => {
            // A terminated conversion has no nullable DOMString to apply.
            // Leave termination reporting to the execution owner.
            let value: v8::Local<v8::Value> = v8::undefined(&scope).into();
            CallbackInvocationOutcome::Returned(v8::Global::new(&scope, value))
        }
    }
}

// All worlds and related Pages on this isolate see the same native moves.
// Keep only moves made during an active dispatch or inspection. A nested
// invocation starts at its own position in the log.
struct NodeMove {
    source: *const PageScriptHost,
    old_node: DomHandle,
    destination: Rc<RefCell<PageScriptHost>>,
    new_node: DomHandle,
}

#[derive(Default)]
struct ListenerMoves {
    depth: Cell<usize>,
    entries: RefCell<Vec<NodeMove>>,
}

pub(crate) struct ListenerDispatch {
    host: *mut PageScriptHost,
    moves: Rc<ListenerMoves>,
    start: usize,
}

impl Drop for ListenerDispatch {
    fn drop(&mut self) {
        let depth = self.moves.depth.get() - 1;
        self.moves.depth.set(depth);
        if depth == 0 && !self.moves.entries.borrow().is_empty() {
            self.moves.entries.take();
        }
    }
}

impl ListenerDispatch {
    pub(crate) fn new(scope: &mut v8::PinScope<'_, '_>, host: *mut PageScriptHost) -> Self {
        let moves = scope
            .get_slot::<Rc<ListenerMoves>>()
            .cloned()
            .unwrap_or_else(|| {
                let moves = Rc::new(ListenerMoves::default());
                scope.set_slot(moves.clone());
                moves
            });
        let start = moves.entries.borrow().len();
        moves.depth.set(moves.depth.get() + 1);
        Self { host, moves, start }
    }

    pub(crate) fn node_adopted(
        scope: &mut v8::PinScope<'_, '_>,
        source: &PageScriptHost,
        old_node: DomHandle,
        destination: &PageScriptHost,
        new_node: DomHandle,
    ) {
        if let Some(active) = scope.get_slot::<Rc<ListenerMoves>>()
            && active.depth.get() != 0
            && let Some(host) = destination
                .page_script_environment()
                .and_then(|env| env.document_host())
            && std::ptr::eq(host.as_ptr(), destination)
        {
            active.entries.borrow_mut().push(NodeMove {
                source,
                old_node,
                destination: host,
                new_node,
            });
        }
    }

    pub(crate) fn location(
        &self,
        target: EventTargetHandle,
    ) -> (*mut PageScriptHost, EventTargetHandle) {
        let EventTargetHandle::Node(mut node) = target else {
            return (self.host, target);
        };
        let mut host = self.host;
        for movement in &self.moves.entries.borrow()[self.start..] {
            if movement.source == host && movement.old_node == node {
                host = movement.destination.as_ptr();
                node = movement.new_node;
            }
        }
        (host, EventTargetHandle::Node(node))
    }

    // Check each phase as it is reached. A listener earlier on the path
    // can adopt a node or change a later target's registrations.
    fn has_listeners(
        &self,
        path_target: EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
        legacy: Option<&str>,
        filter: Option<ListenerFilter>,
    ) -> bool {
        let (host_ptr, target) = self.location(path_target);
        if matches!(target, EventTargetHandle::PopupWindow(_)) {
            // Popup listeners live on their Window, outside the host registry.
            return true;
        }
        if filter != Some(ListenerFilter::Capturing) {
            unsafe { &mut *host_ptr }.ensure_inline_handlers(target);
        }
        let registry = &unsafe { &*host_ptr }.events;
        let entries = registry.entries(target, event_type);
        let entries = match legacy {
            Some(legacy) if entries.is_empty() => registry.entries(target, legacy),
            _ => entries,
        };
        match filter {
            Some(ListenerFilter::Capturing) => entries.iter().any(|entry| entry.capture),
            Some(ListenerFilter::Bubbling) => entries.iter().any(|entry| !entry.capture),
            None => !entries.is_empty(),
        }
    }

    // A Node has a capture invocation and a bubble invocation, each taking
    // its own snapshot. Direct Window dispatch takes one snapshot in list order.
    pub(crate) fn invoke_at_target<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        target: EventTargetHandle,
        in_shadow_tree: bool,
        event_type: &(impl EventTypeKey + ?Sized),
        event: v8::Local<'s, v8::Object>,
    ) -> DispatchStatus {
        let phases: &[ListenerFilter] = if target.is_window() {
            &[ListenerFilter::All]
        } else {
            &[ListenerFilter::Capturing, ListenerFilter::Bubbling]
        };
        for &filter in phases {
            let status = invoke_listener_phase(
                scope,
                self,
                target,
                in_shadow_tree,
                event_type,
                event,
                filter,
                true,
            );
            if status != DispatchStatus::Continue {
                return status;
            }
        }
        DispatchStatus::Continue
    }
}

// Snapshot positions, not callbacks. Script can remove a registration or
// replace a handler in place. Never keep a registry borrow across a call to JS.
fn invoke_listener_phase<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dispatch: &ListenerDispatch,
    path_target: EventTargetHandle,
    invocation_target_in_shadow_tree: bool,
    event_type: &(impl EventTypeKey + ?Sized),
    event: v8::Local<'s, v8::Object>,
    filter: ListenerFilter,
    at_target: bool,
) -> DispatchStatus {
    let (host_ptr, target) = dispatch.location(path_target);
    if let EventTargetHandle::PopupWindow(popup) = target {
        return unsafe { &mut *host_ptr }.call_popup_window_event_path_listeners(
            scope,
            popup,
            event_type,
            event,
            filter == ListenerFilter::Capturing,
            at_target,
        );
    }
    if !event_target_is_current(host_ptr, target) {
        return DispatchStatus::StopPropagation;
    }
    if filter != ListenerFilter::Capturing {
        unsafe { &mut *host_ptr }.ensure_inline_handlers(target);
    }
    let entries = unsafe { &*host_ptr }.events.entries(target, event_type);
    if entries.is_empty() {
        if let Some(legacy) = trusted_legacy_event_type(scope, event, event_type) {
            return with_legacy_event_type(scope, event, legacy, |scope| {
                invoke_listener_phase(
                    scope,
                    dispatch,
                    path_target,
                    invocation_target_in_shadow_tree,
                    legacy,
                    event,
                    filter,
                    at_target,
                )
            });
        }
        return DispatchStatus::Continue;
    }
    let policy = crate::context_bootstrap::EventWorldPolicy::for_event(scope, event);
    let ids: SmallVec<[_; 4]> = entries
        .iter()
        .filter(|entry| match filter {
            ListenerFilter::Capturing => entry.capture,
            ListenerFilter::Bubbling => !entry.capture,
            ListenerFilter::All => true,
        })
        .filter(|entry| policy.allows(entry.world))
        .map(|entry| entry.id)
        .collect();
    if ids.is_empty() {
        return DispatchStatus::Continue;
    }

    let invoke = |scope: &mut v8::PinScope<'s, '_>| {
        let timing_enabled = moli_trace::cdp_nav_timing_enabled();
        if timing_enabled {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "event_listener_batch_start",
                event_type = %event_type, ?target, ?filter, at_target,
                listener_count = ids.len(),
            );
        }
        for (listener_index, listener_id) in ids.into_iter().enumerate() {
            if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope) {
                return DispatchStatus::StopImmediate;
            }
            let (mut host_ptr, mut target) = dispatch.location(path_target);
            let Some(entry) =
                unsafe { &*host_ptr }
                    .events
                    .registration(target, event_type, listener_id)
            else {
                continue;
            };
            let is_handler = matches!(entry.kind, ListenerKind::Handler(_));
            let callback_id = match entry.kind {
                ListenerKind::SvgEventbase { instance, .. } => {
                    unsafe { &mut *host_ptr }.trigger_svg_event_instance(instance);
                    continue;
                }
                ListenerKind::Handler(HandlerValue::Uncompiled(_)) => {
                    let Some(name) = event_type.as_str() else {
                        continue;
                    };
                    if crate::native_bridge::element::compile_inline_handler(
                        scope, host_ptr, target, name,
                    )
                    .is_none()
                    {
                        continue;
                    }
                    (host_ptr, target) = dispatch.location(path_target);
                    let Some(registered) = unsafe { &*host_ptr }
                        .events
                        .registration(target, event_type, listener_id)
                        .and_then(|registration| registration.callback_id())
                    else {
                        continue;
                    };
                    registered
                }
                ListenerKind::Handler(HandlerValue::Null) => continue,
                ListenerKind::Handler(HandlerValue::Compiled(id)) | ListenerKind::Listener(id) => {
                    id
                }
            };
            // Retirement prevents execution, but does not unregister a
            // listener owned by another Page or hide its JS value.
            let Some(prepared) = unsafe { &*host_ptr }.prepare_event_callback(scope, callback_id)
            else {
                continue;
            };
            if entry.once {
                let host = unsafe { &mut *host_ptr };
                host.events
                    .remove_registration(target, event_type, listener_id);
                host.unregister_abort_target_listener(callback_id);
                host.release_event_callback(callback_id);
            }

            if is_handler && target.is_window() && event_type.is_type("beforeunload") {
                invoke_prepared_before_unload_event_handler(
                    scope,
                    host_ptr,
                    target,
                    invocation_target_in_shadow_tree,
                    event_type,
                    "onbeforeunload",
                    prepared,
                    event,
                );
                if event_internal_bool_flag(scope, event, EVENT_STOP_IMMEDIATE_SLOT) {
                    return DispatchStatus::StopImmediate;
                }
                continue;
            }
            let error_arguments = (is_handler && target.is_window() && event_type.is_type("error"))
                .then(|| error_event_handler_arguments(scope, event))
                .flatten();
            let arguments = [event.into()];
            let listener_started = timing_enabled.then(Instant::now);
            let layout_trace_before =
                timing_enabled.then(|| unsafe { &*host_ptr }.layout_metric_trace_snapshot());
            let description = timing_enabled.then(|| {
                let callback = prepared.callback(scope);
                describe_listener(scope, callback)
            });
            if entry.passive {
                set_event_internal_flag(scope, event, EVENT_PASSIVE_SLOT, true);
            }
            let name = if is_handler {
                format!("on{event_type}")
            } else {
                format!("{event_type} listener")
            };
            let returned = invoke_prepared_event_callback(
                scope,
                host_ptr,
                invocation_target_in_shadow_tree,
                event_type,
                &name,
                prepared,
                target,
                event,
                error_arguments
                    .as_ref()
                    .map_or(arguments.as_slice(), |args| args.as_slice()),
            );
            if entry.passive {
                set_event_internal_flag(scope, event, EVENT_PASSIVE_SLOT, false);
            }
            if is_handler && let Some(returned) = returned {
                let value = v8::Local::new(scope, returned);
                let kind = if error_arguments.is_some() {
                    EventHandlerType::OnErrorEventHandler
                } else {
                    EventHandlerType::EventHandler
                };
                apply_event_handler_return_value(scope, event, value, kind);
            }
            if let (
                Some(listener_started),
                Some((function_name, script_id, script_url, line_number, column_number)),
            ) = (listener_started, description)
            {
                let layout_trace = layout_trace_before
                    .map(|before| {
                        unsafe { &*host_ptr }
                            .layout_metric_trace_snapshot()
                            .saturating_delta(before)
                    })
                    .unwrap_or_default();
                tracing::info!(
                    target: "moli_cdp_nav_timing",
                    stage = if is_handler { "event_handler_property_invoked" } else { "event_listener_invoked" },
                    handler_name = name.as_str(),
                    listener_id, event_type = %event_type, ?target, ?filter, at_target, listener_index,
                    function_name = function_name.as_str(), script_id,
                    script_url = script_url.as_deref().unwrap_or(""),
                    line_number = line_number.map(u64::from),
                    column_number = column_number.map(u64::from),
                    capture_flag = entry.capture, is_once = entry.once, is_passive = entry.passive,
                    layout_client_rect_count = layout_trace.client_rect_count,
                    layout_client_rect_ms = layout_trace.client_rect_ms(),
                    layout_offset_parent_count = layout_trace.offset_parent_count,
                    layout_offset_parent_ms = layout_trace.offset_parent_ms(),
                    layout_offset_position_count = layout_trace.offset_position_count,
                    layout_offset_position_ms = layout_trace.offset_position_ms(),
                    elapsed_ms = listener_started.elapsed().as_millis(),
                );
            }
            if !event_target_is_current(host_ptr, target) {
                return DispatchStatus::StopPropagation;
            }
            if event_internal_bool_flag(scope, event, EVENT_STOP_IMMEDIATE_SLOT) {
                return DispatchStatus::StopImmediate;
            }
        }
        event_dispatch_status(scope, event)
    };
    match target {
        EventTargetHandle::ChildWindow(child) => PageScriptHost::with_child_window_event_dispatch(
            scope,
            host_ptr,
            child.child_handle(),
            invoke,
        ),
        _ => invoke(scope),
    }
}

fn event_target_is_current(host_ptr: *mut PageScriptHost, target: EventTargetHandle) -> bool {
    match target {
        EventTargetHandle::ChildWindow(target) => {
            unsafe { &*host_ptr }.child_window_event_target_is_current(target)
        }
        EventTargetHandle::PopupWindow(target) => {
            unsafe { &*host_ptr }.popup_window_event_target_is_current(target)
        }
        EventTargetHandle::Window | EventTargetHandle::Node(_) => true,
    }
}

pub(crate) fn report_event_listener_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event_type: &(impl EventTypeKey + ?Sized),
    handler: v8::Local<'s, v8::Function>,
    report: &V8ExceptionReport,
) {
    let relevant_identity = handler.get_creation_context(scope).and_then(|context| {
        unsafe { &*host_ptr }.window_execution_context_identity_for_v8_context(scope, context)
    });
    let child_handle = callback_error_window_handle(scope, handler);
    report_event_callback_exception(
        scope,
        host_ptr,
        handler
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context()),
        event_type,
        relevant_identity,
        child_handle,
        report,
    );
}

pub(crate) fn report_event_callback_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    relevant_context: v8::Local<'s, v8::Context>,
    event_type: &(impl EventTypeKey + ?Sized),
    relevant_identity: Option<crate::native_bridge::WindowExecutionContextIdentity>,
    child_handle: Option<DomHandle>,
    report: &V8ExceptionReport,
) {
    if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope) {
        return;
    }

    // CallbackInvoker restored the dispatcher. Create the ErrorEvent in the throwing realm.
    let scope = &mut v8::ContextScope::new(scope, relevant_context);
    let exposed = report.for_error_event();
    let report = exposed.as_ref();
    let child_handle = child_handle.or_else(|| {
        relevant_identity.and_then(|identity| match identity.dispatch_scope() {
            crate::native_bridge::OwnerDispatchScope::Child(handle) => Some(handle),
            crate::native_bridge::OwnerDispatchScope::Top
            | crate::native_bridge::OwnerDispatchScope::LightweightPopup(_) => None,
        })
    });
    if let Some(handle) = child_handle {
        let reporting_owner = relevant_identity
            .map(|identity| identity.owner())
            .or_else(|| {
                unsafe { &*host_ptr }.current_window_execution_context_owner(
                    crate::native_bridge::OwnerDispatchScope::Child(handle),
                )
            });
        let _error_reporting_scope = if let Some(owner) = reporting_owner {
            let Some(reporting_scope) =
                (unsafe { &mut *host_ptr }).enter_window_error_reporting_scope(owner)
            else {
                return;
            };
            Some(reporting_scope)
        } else if event_type.is_type("error") {
            return;
        } else {
            None
        };
        let event = {
            let host = unsafe { &mut *host_ptr };
            host.child_browsing_context_window_wrapper(scope, handle)
                .and_then(|_| event_listener_error_event_from_report(scope, report))
        };
        if let Some(event) = event {
            dispatch_window_callback_exception(scope, host_ptr, Some((handle, event)), report);
            return;
        }
    }

    dispatch_window_callback_exception(scope, host_ptr, None, report);
}

fn callback_error_window_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: v8::Local<'s, v8::Function>,
) -> Option<DomHandle> {
    if let Some(handle) =
        get_private_value(scope, callback.into(), CALLBACK_ERROR_WINDOW_HANDLE_SLOT)
            .and_then(|value| dom_handle_from_value(scope, value))
    {
        return Some(handle);
    }
    let context = callback.get_creation_context(scope)?;
    let global = context.global(scope);
    if let Some(handle) = get_private_value(scope, global, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)
        .and_then(|value| dom_handle_from_value(scope, value))
    {
        return Some(handle);
    }
    None
}

fn dom_handle_from_value(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<DomHandle> {
    if let Ok(big) = v8::Local::<v8::BigInt>::try_from(value) {
        let (index, lossless) = big.u64_value();
        return lossless.then(|| DomHandle::new(index as usize));
    }
    let handle = value.number_value(scope)?;
    (handle.is_finite() && handle >= 0.0 && handle.fract() == 0.0)
        .then(|| DomHandle::new(handle as usize))
}

fn event_listener_error_event_from_report<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    report: &V8ExceptionReport,
) -> Option<v8::Local<'s, v8::Object>> {
    let error_value = report
        .exception
        .as_ref()
        .map(|exception| v8::Local::new(scope, exception))
        .unwrap_or_else(|| v8::null(scope).into());
    construct_original_error_event(
        scope,
        &report.summary,
        report.source.as_deref().unwrap_or(""),
        report.line.unwrap_or(0) as u32,
        report.column.unwrap_or(0) as u32,
        error_value,
    )
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PublicEventDispatchResult {
    pub default_prevented: bool,
    canceled_before_dispatch: bool,
}

impl PublicEventDispatchResult {
    pub(crate) fn allows_default(self) -> bool {
        !self.default_prevented && !self.canceled_before_dispatch
    }

    pub(crate) fn dispatch_event_return_value(self) -> bool {
        self.allows_default()
    }
}

pub(crate) fn describe_listener(
    scope: &mut v8::PinScope<'_, '_>,
    callback: v8::Local<'_, v8::Object>,
) -> (String, i32, Option<String>, Option<u32>, Option<u32>) {
    let Ok(listener) = v8::Local::<v8::Function>::try_from(callback) else {
        return ("handleEvent".to_owned(), -1, None, None, None);
    };
    let function_name = v8::Local::<v8::String>::try_from(listener.get_name(scope))
        .map(|name| name.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let script_id = listener.script_id();
    let script_url = listener
        .get_script_origin(scope)
        .resource_name()
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty());
    let line_number = listener.get_script_line_number();
    let column_number = listener.get_script_column_number();
    (
        function_name,
        script_id,
        script_url,
        line_number,
        column_number,
    )
}

pub(crate) fn dispatch_public_event<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i>,
    host_ptr: *mut PageScriptHost,
    dispatch_target: EventTargetHandle,
    propagation_path: &[EventTargetHandle],
    event: v8::Local<'s, v8::Object>,
) -> std::result::Result<PublicEventDispatchResult, String> {
    dispatch_public_event_with_original_target(
        scope,
        host_ptr,
        dispatch_target,
        dispatch_target,
        propagation_path,
        event,
    )
}

pub(crate) fn dispatch_public_event_with_original_target<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i>,
    host_ptr: *mut PageScriptHost,
    dispatch_target: EventTargetHandle,
    original_target: EventTargetHandle,
    propagation_path: &[EventTargetHandle],
    event: v8::Local<'s, v8::Object>,
) -> std::result::Result<PublicEventDispatchResult, String> {
    let result = dispatch_public_event_with_original_target_impl(
        scope,
        host_ptr,
        dispatch_target,
        original_target,
        propagation_path,
        event,
    );
    // InputEvent's live ranges end with Node dispatch, including error exits.
    // Direct Window and ordinary EventTarget dispatch retain them in Chromium.
    if matches!(dispatch_target, EventTargetHandle::Node(_)) {
        crate::context_bootstrap::clear_input_event_target_ranges(scope, event);
    }
    result
}

/// Check the actual propagation path before callbacks can change the listener list.
/// A wheel listener can block scrolling under either the modern or legacy name.
fn has_blocking_scroll_listener(
    host: &PageScriptHost,
    path: &[EventTargetHandle],
    event_type: &str,
) -> bool {
    path.iter().copied().any(|target| {
        let blocks = |name: &str| {
            host.events
                .entries(target, name)
                .iter()
                .any(|entry| !entry.passive)
        };
        // Handler attributes on prebuilt documents are imported lazily.
        blocks(event_type)
            || (event_type == "wheel" && blocks("mousewheel"))
            || (!host.events.contains_target(target)
                && host
                    .event_handler_content_attribute_node(target, event_type)
                    .is_some())
    })
}

fn dispatch_public_event_with_original_target_impl<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i>,
    host_ptr: *mut PageScriptHost,
    dispatch_target: EventTargetHandle,
    original_target: EventTargetHandle,
    propagation_path: &[EventTargetHandle],
    event: v8::Local<'s, v8::Object>,
) -> std::result::Result<PublicEventDispatchResult, String> {
    unsafe { &*host_ptr }.debug_assert_not_in_structural_mutation("public event dispatch");
    if let EventTargetHandle::Node(node) = dispatch_target
        && unsafe { &*host_ptr }
            .document_execution_context_for_node(node)
            .is_none()
    {
        return Ok(PublicEventDispatchResult {
            canceled_before_dispatch: true,
            default_prevented: event_default_prevented(scope, event),
        });
    }
    let target_object = event_target_object(scope, host_ptr, dispatch_target)?;
    let dispatch = ListenerDispatch::new(scope, host_ptr);
    let event_type = normalize_public_event_record(scope, event, target_object.into())?;
    // Keyboard input belongs to its dispatch document even if a listener adopts
    // the target into another document before the default action runs.
    let keyboard_dispatch_document = if event_type.is_type("keydown") {
        let host = unsafe { &*host_ptr };
        match dispatch_target {
            EventTargetHandle::Node(handle) => host.dom_host().owner_document_handle(handle),
            EventTargetHandle::Window => Some(host.document_handle()),
            EventTargetHandle::PopupWindow(window) => {
                host.lightweight_popup_document_handle(window.document_owner.popup_id())
            }
            EventTargetHandle::ChildWindow(window) => {
                host.child_browsing_context_document_handle(window.child_handle())
            }
        }
    } else {
        None
    };

    let bubbles = event_bool_property(scope, event, "bubbles");
    let original_related_target = event_related_target_handle(scope, host_ptr, event);
    let original_source_target = event_source_target_handle(scope, host_ptr, event);
    let filtered_path;
    let propagation_path = if let Some(related_target) = original_related_target {
        filtered_path = propagation_path_for_related_target(
            host_ptr,
            original_target,
            related_target,
            propagation_path,
        );
        filtered_path.as_slice()
    } else {
        propagation_path
    };
    // Only clear the flag. Later wheel events in a nonblocking gesture can
    // already be uncancelable, and script-dispatched events keep their init.
    if let Some(name @ ("wheel" | "touchstart" | "touchmove")) = event_type.as_str()
        && crate::context_bootstrap::event_trusted(scope, event)
        && event_bool_property(scope, event, "cancelable")
        && !has_blocking_scroll_listener(unsafe { &*host_ptr }, propagation_path, name)
    {
        define_event_property(
            scope,
            event,
            "cancelable",
            v8::Boolean::new(scope, false).into(),
        );
    }
    // Keep the Window from the original path available to composedPath()
    // even if a listener removes or navigates its iframe during dispatch.
    let path_window = propagation_path
        .last()
        .copied()
        .filter(|target| target.is_window())
        .map(|target| {
            if target == EventTargetHandle::Window {
                Ok(event_window_value_for_path(
                    scope,
                    host_ptr,
                    propagation_path,
                ))
            } else {
                event_target_value(scope, host_ptr, target)
            }
        })
        .transpose()?;
    let post_dispatch_target =
        post_dispatch_retargeted_target(host_ptr, original_target, propagation_path);
    if post_dispatch_target.is_some_and(|target| target != original_target) {
        crate::context_bootstrap::bind_input_event_range_target(scope, event, target_object);
    }
    // Clearing a shadow-scoped target also clears relatedTarget, including
    // non-Node EventTargets that do not have a DOM propagation handle. Read the
    // private state so an author's relatedTarget getter is never invoked.
    let post_dispatch_related_target = if post_dispatch_target.is_none()
        && crate::context_bootstrap::event_attribute(scope, event, "relatedTarget")
            .is_some_and(|value| value.is_object())
    {
        Some(None)
    } else {
        original_related_target.map(|original_related_target| {
            post_dispatch_retargeted_target(host_ptr, original_related_target, propagation_path)
        })
    };
    let post_dispatch_source_target = original_source_target.and_then(|source_target| {
        post_dispatch_retargeted_target(host_ptr, source_target, propagation_path)
    });
    let invocation_targets_in_shadow_tree = propagation_path
        .iter()
        .copied()
        .filter(|target| invocation_target_is_in_shadow_tree(host_ptr, *target))
        .collect::<Vec<_>>();

    // Materialize the path at the first phase with listeners. In light DOM
    // the same private array serves every phase. composedPath() returns a
    // fresh copy to script. Shadow visibility still depends on currentTarget.
    let legacy = trusted_legacy_event_type(scope, event, &event_type);
    let mut path_installed = false;
    let mut prepare_invocation = |scope: &mut v8::PinScope<'s, 'i>,
                                  current: EventTargetHandle,
                                  phase: u32|
     -> std::result::Result<(), String> {
        let object = if current == dispatch_target {
            target_object
        } else {
            event_target_object(scope, host_ptr, current)?
        };
        set_event_current_target(scope, event, object.into());
        set_event_target_for_current_target(scope, host_ptr, event, original_target, current)?;
        set_event_related_target_for_current_target(
            scope,
            host_ptr,
            event,
            original_related_target,
            current,
        )?;
        set_event_source_for_current_target(
            scope,
            host_ptr,
            event,
            original_source_target,
            current,
        )?;
        if !path_installed || !invocation_targets_in_shadow_tree.is_empty() {
            set_event_composed_path_for_current_target(
                scope,
                host_ptr,
                event,
                propagation_path,
                path_window,
                current,
            )?;
            path_installed = true;
        }
        set_event_phase(scope, event, phase);
        Ok(())
    };

    set_event_internal_flag(scope, event, EVENT_DISPATCHING_SLOT, true);
    // Per DOM spec § "event dispatch": each invocation of the inner-invoke
    // algorithm bails out when the stop-propagation (or stop-immediate-
    // propagation) flag is set. A test that calls stopPropagation() (or
    // assigns cancelBubble = true) BEFORE dispatchEvent() expects the very
    // first phase to short-circuit, so seed `stopped` from the pre-existing
    // flag rather than always starting at false.
    let mut stopped = event_internal_bool_flag(scope, event, EVENT_STOP_PROPAGATION_SLOT)
        || event_internal_bool_flag(scope, event, EVENT_STOP_IMMEDIATE_SLOT);

    if !stopped && propagation_path.len() > 1 {
        for ancestor in propagation_path[1..].iter().rev() {
            if !event_target_is_current(host_ptr, *ancestor) {
                stopped = true;
                break;
            }
            if !dispatch.has_listeners(
                *ancestor,
                &event_type,
                legacy,
                Some(ListenerFilter::Capturing),
            ) {
                continue;
            }
            prepare_invocation(
                scope,
                *ancestor,
                event_phase_for_current_target(host_ptr, original_target, *ancestor, 1),
            )?;
            let status = invoke_listener_phase(
                scope,
                &dispatch,
                *ancestor,
                invocation_targets_in_shadow_tree.contains(ancestor),
                &event_type,
                event,
                ListenerFilter::Capturing,
                false,
            );
            if status != DispatchStatus::Continue {
                stopped = true;
                break;
            }
        }
    }

    if !stopped
        && !propagation_path.is_empty()
        && dispatch.has_listeners(dispatch_target, &event_type, legacy, None)
    {
        prepare_invocation(scope, dispatch_target, 2)?;
        stopped = dispatch.invoke_at_target(
            scope,
            dispatch_target,
            invocation_targets_in_shadow_tree.contains(&dispatch_target),
            &event_type,
            event,
        ) != DispatchStatus::Continue;
    }

    if !stopped && propagation_path.len() > 1 {
        for ancestor in propagation_path[1..].iter() {
            if !event_target_is_current(host_ptr, *ancestor) {
                break;
            }
            // A shadow host also gets the non-capturing invocation of a
            // composed non-bubbling event. Capture already ran on descent.
            let phase = event_phase_for_current_target(host_ptr, original_target, *ancestor, 3);
            if !bubbles && phase != 2 {
                continue;
            }
            // HTMLFormElement's local event handling stops a nested submit/reset before the
            // ancestor form's bubble listeners run. Capture still traverses the full path.
            if bubbles
                && stops_submit_or_reset_at_ancestor_form(
                    host_ptr,
                    original_target,
                    *ancestor,
                    &event_type,
                )
            {
                break;
            }
            if !dispatch.has_listeners(
                *ancestor,
                &event_type,
                legacy,
                Some(ListenerFilter::Bubbling),
            ) {
                continue;
            }
            prepare_invocation(scope, *ancestor, phase)?;
            let status = invoke_listener_phase(
                scope,
                &dispatch,
                *ancestor,
                invocation_targets_in_shadow_tree.contains(ancestor),
                &event_type,
                event,
                ListenerFilter::Bubbling,
                phase == 2,
            );
            if status != DispatchStatus::Continue
                || event_internal_bool_flag(scope, event, EVENT_STOP_PROPAGATION_SLOT)
            {
                break;
            }
        }
    }

    set_event_post_dispatch_targets(
        scope,
        host_ptr,
        event,
        post_dispatch_target,
        post_dispatch_related_target,
    )?;
    set_event_post_dispatch_source(scope, host_ptr, event, post_dispatch_source_target)?;
    if event_type.is_type("mouseover")
        && !event_default_prevented(scope, event)
        && let EventTargetHandle::Node(handle) = dispatch_target
    {
        crate::native_bridge::element::perform_hover_interest_default_action_for_dispatched_event(
            scope, host_ptr, handle,
        );
    }
    if event_type.is_type("keydown")
        && event_bool_property(scope, event, "isTrusted")
        && !event_default_prevented(scope, event)
    {
        crate::native_bridge::element::perform_keyboard_focus_default_action_for_dispatched_event(
            scope,
            host_ptr,
            event,
            dispatch_target,
        );
        if let Some(document) = keyboard_dispatch_document {
            crate::native_bridge::element::perform_access_key_default_action_for_dispatched_event(
                scope, host_ptr, event, document,
            );
        }
    }
    finish_dispatch(scope, event);
    Ok(PublicEventDispatchResult {
        default_prevented: event_default_prevented(scope, event),
        canceled_before_dispatch: false,
    })
}

fn stops_submit_or_reset_at_ancestor_form(
    host_ptr: *mut PageScriptHost,
    original_target: EventTargetHandle,
    current_target: EventTargetHandle,
    event_type: &(impl EventTypeKey + ?Sized),
) -> bool {
    if !matches!(event_type.as_str(), Some("submit" | "reset")) || current_target == original_target
    {
        return false;
    }
    let EventTargetHandle::Node(handle) = current_target else {
        return false;
    };
    unsafe { &*host_ptr }
        .dom_host()
        .is_html_element_named(handle, "form")
}

pub(crate) fn dispatch_host_event(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    dispatch_target: EventTargetHandle,
    event_target: EventTargetHandle,
    event_type: &(impl EventTypeKey + ?Sized),
    bubbles: bool,
    cancelable: bool,
) -> std::result::Result<(), String> {
    unsafe { &*host_ptr }.debug_assert_not_in_structural_mutation("host event dispatch");
    let current_target_key = v8str(scope, "currentTarget");
    let target_object = event_target_object(scope, host_ptr, dispatch_target)?;
    let target_value = event_target_value(scope, host_ptr, event_target)?;
    let event = create_host_event(
        scope,
        event_type,
        target_object.into(),
        target_value,
        bubbles,
        cancelable,
    )?;

    let invocation_target_in_shadow_tree =
        invocation_target_is_in_shadow_tree(host_ptr, dispatch_target);
    ListenerDispatch::new(scope, host_ptr).invoke_at_target(
        scope,
        dispatch_target,
        invocation_target_in_shadow_tree,
        event_type,
        event,
    );
    let _ = crate::context_bootstrap::event_backing(scope, event).set(
        scope,
        current_target_key.into(),
        v8::null(scope).into(),
    );
    Ok(())
}

fn set_event_current_target(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) {
    let key = v8str(scope, "currentTarget");
    let _ = crate::context_bootstrap::event_backing(scope, event).set(scope, key.into(), value);
}

fn set_event_phase(scope: &mut v8::PinScope<'_, '_>, event: v8::Local<'_, v8::Object>, phase: u32) {
    let key = v8str(scope, "eventPhase");
    let _ = crate::context_bootstrap::event_backing(scope, event).set(
        scope,
        key.into(),
        v8::Integer::new_from_unsigned(scope, phase).into(),
    );
}

fn set_event_internal_flag(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    key: &str,
    value: bool,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        key,
        v8::Boolean::new(scope, value).into(),
    );
}

fn event_internal_bool_flag<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    key: &str,
) -> bool {
    crate::context_bootstrap::event_private_value(scope, event, key)
        .is_some_and(|value| value.boolean_value(scope))
}

pub(crate) fn event_dispatch_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> DispatchStatus {
    if event_internal_bool_flag(scope, event, EVENT_STOP_IMMEDIATE_SLOT) {
        DispatchStatus::StopImmediate
    } else if event_internal_bool_flag(scope, event, EVENT_STOP_PROPAGATION_SLOT) {
        DispatchStatus::StopPropagation
    } else {
        DispatchStatus::Continue
    }
}

/// Per-spec `(bubbles, cancelable)` defaults for host-dispatched events.
pub(crate) fn host_event_defaults(event_type: &(impl EventTypeKey + ?Sized)) -> (bool, bool) {
    match event_type.as_str() {
        // Events that bubble per spec
        Some("DOMContentLoaded") => (true, false),
        Some("readystatechange") => (false, false),
        Some("scroll") => (true, false),
        Some("scrollend") => (true, false),
        Some("visibilitychange") => (true, false),
        // Non-bubbling events (default)
        Some("load" | "error" | "abort" | "unload" | "beforeunload") => (false, false),
        _ => (false, false),
    }
}

pub(crate) fn create_host_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &(impl EventTypeKey + ?Sized),
    current_target: v8::Local<'s, v8::Value>,
    target: v8::Local<'s, v8::Value>,
    bubbles: bool,
    cancelable: bool,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    // The shared factory uses this realm's Event template. The dispatch owner
    // supplies trust and target state.
    let event = construct_event_instance(scope, event_type, bubbles, cancelable)?;
    mark_event_trusted(scope, event);
    set_event_target(scope, event, target);
    set_event_current_target(scope, event, current_target);
    clear_event_composed_path(scope, event);

    Ok(event)
}

fn construct_event_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &(impl EventTypeKey + ?Sized),
    bubbles: bool,
    cancelable: bool,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    let event_type = event_type
        .to_v8(&scope)
        .ok_or_else(|| "failed to allocate a host Event type".to_owned())?;
    construct_native_event_with_type(
        &mut scope,
        event_type,
        EventInit {
            bubbles,
            cancelable,
            composed: false,
        },
    )
    .ok_or_else(|| "failed to initialize a host Event".to_owned())
}

/// Construct a trusted `AnimationEvent` for a CSS animation lifecycle event.
pub(crate) fn create_animation_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    animation_name: &str,
    elapsed_time: f64,
    pseudo_element: &str,
    target: v8::Local<'s, v8::Value>,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    let event = construct_value_event_instance(
        scope,
        "AnimationEvent",
        event_type,
        ValueEventMembers::Animation {
            name: animation_name,
            elapsed_time,
        },
        pseudo_element,
    )?;
    mark_event_trusted(scope, event);
    set_event_target(scope, event, target);
    set_event_current_target(scope, event, target);
    clear_event_composed_path(scope, event);
    Ok(event)
}

/// Construct a trusted `TransitionEvent` for a CSS transition lifecycle event.
pub(crate) fn create_transition_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    property_name: &str,
    elapsed_time: f64,
    pseudo_element: &str,
    target: v8::Local<'s, v8::Value>,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    let event = construct_value_event_instance(
        scope,
        "TransitionEvent",
        event_type,
        ValueEventMembers::Transition {
            name: property_name,
            elapsed_time,
        },
        pseudo_element,
    )?;
    mark_event_trusted(scope, event);
    set_event_target(scope, event, target);
    set_event_current_target(scope, event, target);
    clear_event_composed_path(scope, event);
    Ok(event)
}

/// The payload was captured when the notification entered its Document queue.
pub(crate) fn create_animation_playback_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    target: v8::Local<'s, v8::Value>,
    current_time: Option<f64>,
    timeline_time: Option<f64>,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    let event =
        construct_native_animation_playback_event(scope, event_type, current_time, timeline_time)
            .ok_or_else(|| "failed to construct AnimationPlaybackEvent".to_owned())?;
    mark_event_trusted(scope, event);
    set_event_target(scope, event, target);
    set_event_current_target(scope, event, target);
    clear_event_composed_path(scope, event);
    Ok(event)
}

enum ValueEventMembers<'a> {
    Animation { name: &'a str, elapsed_time: f64 },
    Transition { name: &'a str, elapsed_time: f64 },
}

fn construct_value_event_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: &str,
    event_type: &str,
    members: ValueEventMembers<'_>,
    pseudo_element: &str,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    let constructor =
        crate::context_bootstrap::ensure_intrinsic_interface_constructor(scope, interface)
            .map_err(|error| {
                format!("failed to resolve intrinsic {interface} constructor: {error}")
            })?;
    let event_type = v8_string(scope, event_type)
        .ok_or_else(|| format!("failed to allocate event type `{event_type}`"))?;
    let pseudo_element =
        v8_string(scope, pseudo_element).ok_or_else(|| "failed to allocate string".to_owned())?;
    let init = match members {
        ValueEventMembers::Animation { name, elapsed_time } => {
            let name =
                v8_string(scope, name).ok_or_else(|| "failed to allocate string".to_owned())?;
            HostAnimationEventInitDeclaration::new(true, false, name, elapsed_time, pseudo_element)
                .bind(scope)
                .map_err(|error| {
                    format!("failed to build AnimationEventInit dictionary: {error}")
                })?
        }
        ValueEventMembers::Transition { name, elapsed_time } => {
            let name =
                v8_string(scope, name).ok_or_else(|| "failed to allocate string".to_owned())?;
            HostTransitionEventInitDeclaration::new(true, false, name, elapsed_time, pseudo_element)
                .bind(scope)
                .map_err(|error| {
                    format!("failed to build TransitionEventInit dictionary: {error}")
                })?
        }
    };
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let scope = try_catch.init();
    constructor
        .new_instance(&scope, &[event_type.into(), init.into()])
        .ok_or_else(|| format!("intrinsic {interface} constructor failed for a host event"))
}

fn normalize_public_event_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    default_target: v8::Local<'s, v8::Value>,
) -> std::result::Result<EventType, String> {
    let type_key = v8str(scope, "type");
    let target_key = v8str(scope, "target");
    let current_target_key = v8str(scope, "currentTarget");

    let event_type_value = crate::context_bootstrap::event_backing(scope, event)
        .get(scope, type_key.into())
        .ok_or_else(|| "Failed to execute 'dispatchEvent': event type is required.".to_owned())?;
    if event_type_value.is_null_or_undefined() {
        return Err("Failed to execute 'dispatchEvent': event type is required.".to_owned());
    }
    let event_type = event_type_value
        .to_string(scope)
        .map(|value| EventType::from_v8(scope, value))
        .unwrap_or_default();

    let target_value =
        crate::context_bootstrap::event_backing(scope, event).get(scope, target_key.into());
    if target_value.is_none() || target_value.is_some_and(|value| value.is_null_or_undefined()) {
        if crate::context_bootstrap::event_trusted(scope, event)
            && crate::context_bootstrap::event_is_mouse_event(scope, event)
            && let Ok(target) = v8::Local::<v8::Object>::try_from(default_target)
        {
            crate::window_host::sample_input_event_page_point(scope, event, target);
        }
        set_event_target(scope, event, default_target);
    }
    let _ = crate::context_bootstrap::event_backing(scope, event).set(
        scope,
        current_target_key.into(),
        default_target,
    );
    // `dispatchEvent()` brand-checks the initialized Event private slot before
    // reaching this function. Its methods and legacy accessors therefore come
    // from the intrinsic Event prototype and must not be shadowed here.
    clear_event_composed_path(scope, event);

    Ok(event_type)
}

fn event_default_prevented(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
) -> bool {
    let default_prevented_key = v8str(scope, "defaultPrevented");
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, default_prevented_key.into())
        .is_some_and(|value| value.boolean_value(scope))
}

fn event_target_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
) -> std::result::Result<v8::Local<'s, v8::Object>, String> {
    match target {
        EventTargetHandle::Window => Ok(scope.get_current_context().global(scope)),
        EventTargetHandle::ChildWindow(target) => unsafe { &mut *host_ptr }
            .child_window_event_target_wrapper(scope, target)
            .ok_or_else(|| format!("stale child Window event target `{target:?}`")),
        EventTargetHandle::PopupWindow(target) => unsafe { &*host_ptr }
            .popup_window_event_target_wrapper(scope, target)
            .ok_or_else(|| format!("stale popup Window event target `{target:?}`")),
        EventTargetHandle::Node(handle) => {
            let wrapper = unsafe { &mut *host_ptr }
                .native_bridge_mut()
                .wrap_handle(scope, host_ptr, handle)
                .ok_or_else(|| format!("failed to resolve event target wrapper `{handle:?}`"))?;
            Ok(get_private_object(scope, wrapper, DOM_PARSER_FOREIGN_NODE_SLOT).unwrap_or(wrapper))
        }
    }
}

pub(crate) fn event_target_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
) -> std::result::Result<v8::Local<'s, v8::Value>, String> {
    Ok(match target {
        EventTargetHandle::Window => scope.get_current_context().global(scope).into(),
        EventTargetHandle::ChildWindow(target) => {
            event_target_object(scope, host_ptr, EventTargetHandle::ChildWindow(target))?.into()
        }
        EventTargetHandle::PopupWindow(target) => {
            event_target_object(scope, host_ptr, EventTargetHandle::PopupWindow(target))?.into()
        }
        EventTargetHandle::Node(handle) => {
            event_target_object(scope, host_ptr, EventTargetHandle::Node(handle))?.into()
        }
    })
}

fn event_target_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
    event: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    match target {
        EventTargetHandle::Window => scope.get_current_context().global(scope).into(),
        EventTargetHandle::ChildWindow(target) => unsafe { &mut *host_ptr }
            .child_window_event_target_wrapper(scope, target)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into()),
        EventTargetHandle::PopupWindow(target) => unsafe { &*host_ptr }
            .popup_window_event_target_wrapper(scope, target)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into()),
        EventTargetHandle::Node(_) => {
            let key = v8str(scope, "currentTarget");
            crate::context_bootstrap::event_backing(scope, event)
                .get(scope, key.into())
                .unwrap_or_else(|| v8::undefined(scope).into())
        }
    }
}

fn set_event_target_for_current_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    original_target: EventTargetHandle,
    current_target: EventTargetHandle,
) -> std::result::Result<(), String> {
    let target = retarget_event_target(host_ptr, original_target, current_target);
    let target_value = event_target_value(scope, host_ptr, target)?;
    set_event_target(scope, event, target_value);
    Ok(())
}

fn set_event_related_target_for_current_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    original_related_target: Option<EventTargetHandle>,
    current_target: EventTargetHandle,
) -> std::result::Result<(), String> {
    let Some(original_related_target) = original_related_target else {
        return Ok(());
    };
    let related_target = retarget_event_target(host_ptr, original_related_target, current_target);
    let related_value = event_target_value(scope, host_ptr, related_target)?;
    let _ = crate::context_bootstrap::event_backing(scope, event).set(
        scope,
        v8str(scope, "relatedTarget").into(),
        related_value,
    );
    Ok(())
}

fn set_event_source_for_current_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    original_source_target: Option<EventTargetHandle>,
    current_target: EventTargetHandle,
) -> std::result::Result<(), String> {
    let Some(original_source_target) = original_source_target else {
        return Ok(());
    };
    let source = retarget_event_target(host_ptr, original_source_target, current_target);
    let source_value = event_target_value(scope, host_ptr, source)?;
    set_event_source_value(scope, event, source_value);
    Ok(())
}

fn set_event_composed_path_for_current_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    propagation_path: &[EventTargetHandle],
    path_window: Option<v8::Local<'s, v8::Value>>,
    current_target: EventTargetHandle,
) -> std::result::Result<(), String> {
    let visible_path = visible_event_path(host_ptr, propagation_path, current_target);
    let path = visible_path
        .into_iter()
        .map(|handle| match path_window {
            Some(window) if handle.is_window() => Ok(window),
            _ => event_target_value(scope, host_ptr, handle),
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let path = serialize_v8_iter_array(scope, path).unwrap_or_else(|| v8::Array::new(scope, 0));
    set_event_composed_path(scope, event, path);
    Ok(())
}

fn event_window_value_for_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    propagation_path: &[EventTargetHandle],
) -> v8::Local<'s, v8::Value> {
    let document_handle = {
        let runtime = unsafe { &*host_ptr };
        propagation_path.iter().find_map(|entry| {
            let EventTargetHandle::Node(handle) = entry else {
                return None;
            };
            runtime
                .dom_host()
                .node(*handle)
                .is_some_and(moli_dom::native::Node::is_document)
                .then_some(*handle)
        })
    };
    if let Some(document_handle) = document_handle {
        let runtime = unsafe { &mut *host_ptr };
        if let Some(child_handle) =
            runtime.child_browsing_context_handle_by_document_handle(scope, document_handle)
            && let Some(window) = runtime.child_browsing_context_window_wrapper(scope, child_handle)
        {
            return window.into();
        }
    }
    scope.get_current_context().global(scope).into()
}

fn event_phase_for_current_target(
    host_ptr: *mut PageScriptHost,
    original_target: EventTargetHandle,
    current_target: EventTargetHandle,
    ancestor_phase: u32,
) -> u32 {
    if retarget_event_target(host_ptr, original_target, current_target) == current_target {
        2
    } else {
        ancestor_phase
    }
}

fn set_event_post_dispatch_targets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    post_dispatch_target: Option<EventTargetHandle>,
    post_dispatch_related_target: Option<Option<EventTargetHandle>>,
) -> std::result::Result<(), String> {
    let target_value = match post_dispatch_target {
        Some(target) => event_target_value(scope, host_ptr, target)?,
        None => v8::null(scope).into(),
    };
    set_event_target(scope, event, target_value);

    if let Some(related_target) = post_dispatch_related_target {
        let related_value = match related_target {
            Some(related_target) => event_target_value(scope, host_ptr, related_target)?,
            None => v8::null(scope).into(),
        };
        let _ = crate::context_bootstrap::event_backing(scope, event).set(
            scope,
            v8str(scope, "relatedTarget").into(),
            related_value,
        );
    }

    Ok(())
}

fn set_event_post_dispatch_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    post_dispatch_source: Option<EventTargetHandle>,
) -> std::result::Result<(), String> {
    let Some(source_target) = post_dispatch_source else {
        return Ok(());
    };
    let source_value = event_target_value(scope, host_ptr, source_target)?;
    set_event_source_value(scope, event, source_value);
    Ok(())
}

fn post_dispatch_retargeted_target(
    host_ptr: *mut PageScriptHost,
    original_target: EventTargetHandle,
    propagation_path: &[EventTargetHandle],
) -> Option<EventTargetHandle> {
    let current_target = *propagation_path.last()?;
    let runtime = unsafe { &*host_ptr };
    if matches!(
        current_target,
        EventTargetHandle::Node(handle) if runtime.dom_host().is_shadow_root(handle)
    ) {
        return None;
    }
    Some(retarget_event_target(
        host_ptr,
        original_target,
        current_target,
    ))
}

fn invocation_target_is_in_shadow_tree(
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
) -> bool {
    let EventTargetHandle::Node(handle) = target else {
        return false;
    };
    let runtime = unsafe { &*host_ptr };
    runtime.dom_host().is_shadow_root(handle)
        || runtime.dom_host().containing_shadow_root(handle).is_some()
}

fn event_related_target_handle(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'_, v8::Object>,
) -> Option<EventTargetHandle> {
    let value = crate::context_bootstrap::event_backing(scope, event)
        .get(scope, v8str(scope, "relatedTarget").into())?;
    if value.is_null_or_undefined() || !value.is_object() {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    if let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object(scope, object)
        && runtime_ptr == host_ptr
    {
        return Some(EventTargetHandle::Node(handle));
    }
    crate::native_bridge::document::detached_native_handle_for_runtime(scope, host_ptr, object)
        .map(EventTargetHandle::Node)
}

fn event_source_target_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    event: v8::Local<'s, v8::Object>,
) -> Option<EventTargetHandle> {
    // ToggleEvent/CommandEvent retain their original source and retarget it
    // on every getter read, including outside dispatch and after tree changes.
    if crate::context_bootstrap::event_source_retargets_on_access(scope, event) {
        return None;
    }
    let value = crate::context_bootstrap::event_attribute(scope, event, "source")?;
    if value.is_null_or_undefined() || !value.is_object() {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object(scope, object).ok()?;
    (runtime_ptr == host_ptr).then_some(EventTargetHandle::Node(handle))
}

fn propagation_path_for_related_target(
    host_ptr: *mut PageScriptHost,
    original_target: EventTargetHandle,
    original_related_target: EventTargetHandle,
    propagation_path: &[EventTargetHandle],
) -> Vec<EventTargetHandle> {
    let mut path = Vec::new();
    for &current_target in propagation_path {
        let target = retarget_event_target(host_ptr, original_target, current_target);
        let related_target =
            retarget_event_target(host_ptr, original_related_target, current_target);
        if target == related_target
            && retargets_are_hidden_by_shadow_boundary(
                host_ptr,
                original_target,
                original_related_target,
                current_target,
            )
        {
            continue;
        }
        path.push(current_target);
    }
    path
}

fn retargets_are_hidden_by_shadow_boundary(
    host_ptr: *mut PageScriptHost,
    original_target: EventTargetHandle,
    original_related_target: EventTargetHandle,
    current_target: EventTargetHandle,
) -> bool {
    [original_target, original_related_target]
        .into_iter()
        .any(|target| target_has_inaccessible_shadow_root(host_ptr, target, current_target))
}

fn target_has_inaccessible_shadow_root(
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
    current_target: EventTargetHandle,
) -> bool {
    let EventTargetHandle::Node(handle) = target else {
        return false;
    };
    let runtime = unsafe { &*host_ptr };
    let mut current = handle;
    loop {
        let Some(root) = runtime.dom_host().containing_shadow_root(current) else {
            return false;
        };
        if !current_target_can_access_shadow_root(host_ptr, current_target, root) {
            return true;
        }
        let Some(host) = runtime.dom_host().shadow_root_host(root) else {
            return false;
        };
        current = host;
    }
}

fn retarget_event_target(
    host_ptr: *mut PageScriptHost,
    original_target: EventTargetHandle,
    current_target: EventTargetHandle,
) -> EventTargetHandle {
    let EventTargetHandle::Node(candidate) = original_target else {
        return original_target;
    };
    let against = match current_target {
        EventTargetHandle::Node(handle) => Some(handle),
        EventTargetHandle::Window
        | EventTargetHandle::ChildWindow(_)
        | EventTargetHandle::PopupWindow(_) => None,
    };
    let runtime = unsafe { &*host_ptr };
    EventTargetHandle::Node(runtime.dom_host().retarget(candidate, against))
}

fn visible_event_path(
    host_ptr: *mut PageScriptHost,
    propagation_path: &[EventTargetHandle],
    current_target: EventTargetHandle,
) -> Vec<EventTargetHandle> {
    let runtime = unsafe { &*host_ptr };
    let inaccessible_closed_roots = propagation_path
        .iter()
        .filter_map(|entry| {
            let EventTargetHandle::Node(handle) = entry else {
                return None;
            };
            (runtime.dom_host().is_shadow_root(*handle)
                && runtime.dom_host().shadow_root_mode(*handle).as_deref() == Some("closed")
                && !current_target_can_access_shadow_root(host_ptr, current_target, *handle))
            .then_some(*handle)
        })
        .collect::<Vec<_>>();

    propagation_path
        .iter()
        .copied()
        .filter(|entry| {
            let EventTargetHandle::Node(handle) = entry else {
                return true;
            };
            !inaccessible_closed_roots.iter().any(|closed_root| {
                shadow_including_tree_contains(runtime.dom_host(), *closed_root, *handle)
            })
        })
        .collect()
}

fn current_target_can_access_shadow_root(
    host_ptr: *mut PageScriptHost,
    current_target: EventTargetHandle,
    shadow_root: NativeNodeId,
) -> bool {
    let runtime = unsafe { &*host_ptr };
    match current_target {
        EventTargetHandle::Window
        | EventTargetHandle::ChildWindow(_)
        | EventTargetHandle::PopupWindow(_) => false,
        EventTargetHandle::Node(handle) => {
            shadow_including_tree_contains(runtime.dom_host(), shadow_root, handle)
        }
    }
}

fn shadow_including_tree_contains(
    dom_host: &moli_dom::native::DomHost,
    root: NativeNodeId,
    handle: NativeNodeId,
) -> bool {
    dom_host.shadow_including_contains(root, handle)
}

fn event_bool_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    key: &str,
) -> bool {
    let Some(key) = v8_string(scope, key) else {
        return false;
    };
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, key.into())
        .is_some_and(|value| value.boolean_value(scope))
}
