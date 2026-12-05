use super::{PageScriptHost, WindowExecutionContextIdentity, WindowExecutionContextOwner};
use crate::common_runtime::{CommonRuntimeBinding, RuntimeExecutionContext};
use crate::event_type::EventTypeKey;
use moli_webidl_callback::{PreparedWebIdlCallbackInterface, WebIdlCallbackInterface};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum EventCallbackKind {
    Listener,
    Handler,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct EventCallbackId(u64);

struct EventCallbackRecord {
    callback: WebIdlCallbackInterface,
    kind: EventCallbackKind,
    resource_initiator: Option<crate::resource_initiator::CallbackInitiator>,
    relevant_identity: Option<WindowExecutionContextIdentity>,
    registration_identity: Option<WindowExecutionContextIdentity>,
    #[cfg(test)]
    incumbent_identity: Option<WindowExecutionContextIdentity>,
}

pub(crate) struct PreparedEventCallback {
    callback: PreparedWebIdlCallbackInterface,
    kind: EventCallbackKind,
    resource_initiator: Option<crate::resource_initiator::CallbackInitiator>,
    relevant_identity: Option<WindowExecutionContextIdentity>,
    relevant_host: *mut PageScriptHost,
}

pub(crate) struct WindowErrorReportingScope {
    host_ptr: *mut PageScriptHost,
    owner: WindowExecutionContextOwner,
}

impl Drop for WindowErrorReportingScope {
    fn drop(&mut self) {
        let removed = unsafe { &mut *self.host_ptr }
            .active_window_error_report_owners
            .remove(&self.owner);
        debug_assert!(removed, "Window error reporting scope must be active");
    }
}

impl PreparedEventCallback {
    pub(crate) fn invocation<'s, 'a>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Value>,
        arguments: &'a [v8::Local<'s, v8::Value>],
        current_event: Option<v8::Local<'s, v8::Object>>,
    ) -> crate::callback_invocation::CallbackInvocation<'s, 'a> {
        let invocation = crate::callback_invocation::CallbackInvocation::new(
            self.callback(scope),
            receiver,
            self.relevant_context(scope),
            self.incumbent_context(scope),
            self.is_callable(),
            "handleEvent",
            arguments,
            current_event,
        );
        let invocation = if let Some(initiator) = self.resource_initiator() {
            invocation.with_resource_initiator(initiator.clone())
        } else {
            invocation
        };
        if self.kind == EventCallbackKind::Handler {
            invocation.with_legacy_event_handler()
        } else {
            invocation
        }
    }

    pub(crate) fn callback<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Object> {
        self.callback.callback(scope)
    }

    pub(crate) fn relevant_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        self.callback.relevant_context(scope)
    }

    pub(crate) fn incumbent_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        self.callback.incumbent_context(scope)
    }

    pub(crate) fn resource_initiator(
        &self,
    ) -> Option<&crate::resource_initiator::CallbackInitiator> {
        self.resource_initiator.as_ref()
    }

    pub(crate) fn relevant_identity(&self) -> Option<WindowExecutionContextIdentity> {
        self.relevant_identity
    }

    pub(crate) fn relevant_host(&self) -> *mut PageScriptHost {
        self.relevant_host
    }

    pub(crate) fn is_callable(&self) -> bool {
        self.callback.callable_at_conversion()
    }
}

#[derive(Default)]
pub(super) struct EventCallbackRegistry {
    records: HashMap<EventCallbackId, EventCallbackRecord>,
}

impl EventCallbackRegistry {
    fn allocate_id(&mut self) -> EventCallbackId {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("event callback id overflow");
        EventCallbackId(id)
    }

    fn take_matching(
        &mut self,
        matches: impl Fn(WindowExecutionContextIdentity) -> bool,
    ) -> HashSet<EventCallbackId> {
        let mut retired = HashSet::new();
        self.records.retain(|id, record| {
            if record.registration_identity.is_some_and(&matches) {
                retired.insert(*id);
                return false;
            }
            true
        });
        retired
    }
}

impl PageScriptHost {
    fn event_callback_host_for_context(
        &self,
        context: v8::Local<'_, v8::Context>,
    ) -> Option<*mut Self> {
        // Bare V8 test contexts have no renderer binding. An installed but
        // disconnected binding, however, must never fall back to this target.
        if context.get_slot::<CommonRuntimeBinding>().is_none() {
            return Some(std::ptr::from_ref(self).cast_mut());
        }
        match CommonRuntimeBinding::from_context(context)?.1 {
            RuntimeExecutionContext::Window(host) => Some(host),
            RuntimeExecutionContext::Worker => None,
        }
    }

    fn event_callback_identity_for_context(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        context: v8::Local<'_, v8::Context>,
    ) -> Option<WindowExecutionContextIdentity> {
        let host_ptr = self.event_callback_host_for_context(context)?;
        let host = unsafe { &*host_ptr };
        host.window_execution_context_identity_for_v8_context(scope, context)
    }

    pub(crate) fn enter_window_error_reporting_scope(
        &mut self,
        owner: WindowExecutionContextOwner,
    ) -> Option<WindowErrorReportingScope> {
        self.active_window_error_report_owners
            .insert(owner)
            .then(|| WindowErrorReportingScope {
                host_ptr: self,
                owner,
            })
    }

    pub(crate) fn adopt_node_listeners(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        source: &mut Self,
        old_node: crate::document_runtime::DomHandle,
        new_node: crate::document_runtime::DomHandle,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        crate::host::ListenerDispatch::node_adopted(scope, source, old_node, self, new_node);
        let Some(mut registrations) = self.events.take_node_from(&mut source.events, old_node)
        else {
            return;
        };
        registrations.move_callbacks(|old_id| {
            let mut record = source
                .event_callbacks
                .records
                .remove(&old_id)
                .expect("live listener owns a callback");
            // The callback keeps its relevant realm. Its registration moves
            // with the target and must outlive the source Document.
            record.registration_identity = wrapper.get_creation_context(scope).and_then(|owner| {
                self.window_execution_context_identity_for_v8_context(scope, owner)
            });
            assert!(
                self.event_callbacks
                    .records
                    .insert(old_id, record)
                    .is_none()
            );
            self.bridge.abort.adopt_target_listener(
                scope,
                &mut source.bridge.abort,
                old_id,
                new_node,
                wrapper,
            );
            old_id
        });
        self.events.install_adopted_node(new_node, registrations);
    }

    pub(crate) fn register_target_event_listener<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
        capture: bool,
        once: bool,
        passive: bool,
    ) -> Option<EventCallbackId> {
        if let crate::document_runtime::EventTargetHandle::ChildWindow(child) = target
            && !self.child_window_event_target_is_current(child)
        {
            return None;
        }
        if self
            .events
            .listener_callback_ids(target, event_type, capture)
            .any(|id| self.event_callback_matches(scope, id, callback))
        {
            return None;
        }

        let callback_id =
            self.register_event_callback(scope, callback, relevant_context, incumbent_context);
        self.capture_event_callback_initiator(scope, callback_id);
        self.ensure_inline_handlers(target);
        let world = super::isolated_window_world_for_context(incumbent_context);
        let id = self.events.insert_listener(
            target,
            event_type,
            callback_id,
            world,
            capture,
            once,
            passive,
        );
        if moli_trace::cdp_nav_timing_enabled() {
            let (function_name, script_id, script_url, line_number, column_number) =
                crate::host::describe_listener(scope, callback);
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "event_listener_registered",
                id, event_type = %event_type, ?target, capture, passive,
                function_name = function_name.as_str(), script_id,
                script_url = script_url.as_deref().unwrap_or(""),
                line_number = line_number.map(u64::from),
                column_number = column_number.map(u64::from),
            );
        }
        Some(callback_id)
    }

    pub(crate) fn remove_registered_event_listener<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
        callback: v8::Local<'s, v8::Object>,
        capture: bool,
    ) -> bool {
        let Some(callback_id) = self
            .events
            .listener_callback_ids(target, event_type, capture)
            .find(|id| self.event_callback_matches(scope, *id, callback))
        else {
            return false;
        };
        let removed = self
            .events
            .remove_listener_by_id(target, event_type, callback_id, capture);
        if removed {
            self.unregister_abort_target_listener(callback_id);
            self.release_event_callback(callback_id);
        }
        removed
    }

    pub(crate) fn set_registered_event_handler_property<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
        handler: Option<v8::Local<'s, v8::Object>>,
    ) {
        let resource_initiator =
            handler.map(|_| crate::resource_initiator::CallbackInitiator::capture(scope));
        let relevant_context = handler
            .and_then(|handler| handler.get_creation_context(scope))
            .unwrap_or_else(|| scope.get_current_context());
        let incumbent_context = scope
            .get_incumbent_context()
            .unwrap_or_else(|| scope.get_current_context());
        self.set_registered_event_handler_property_with_contexts(
            scope,
            target,
            event_type,
            handler,
            relevant_context,
            incumbent_context,
            resource_initiator,
        );
        if handler.is_some()
            && matches!(
                event_type.as_str(),
                Some("animationstart" | "webkitAnimationStart")
            )
        {
            self.queue_animation_start_scan(scope, target);
        }
    }

    pub(crate) fn finish_inline_handler_compilation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
        handler: Option<v8::Local<'s, v8::Function>>,
        target_context: v8::Local<'s, v8::Context>,
    ) -> Option<v8::Local<'s, v8::Function>> {
        use crate::host::HandlerValue;
        // A syntax error can invoke author code. Do not overwrite an assignment
        // or a new document installed by that code.
        if !matches!(
            self.events.handler(target, event_type, None),
            Some(HandlerValue::Null)
        ) {
            return None;
        }
        let handler = handler?;
        let id = self.register_event_handler_callback(
            scope,
            handler.into(),
            target_context,
            target_context,
        );
        self.events
            .set_handler(target, event_type, None, Some(HandlerValue::Compiled(id)));
        Some(handler)
    }

    fn set_registered_event_handler_property_with_contexts<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
        handler: Option<v8::Local<'s, v8::Object>>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
        resource_initiator: Option<crate::resource_initiator::CallbackInitiator>,
    ) {
        let callback_id = handler.map(|handler| {
            self.register_event_handler_callback(
                scope,
                handler,
                relevant_context,
                incumbent_context,
            )
        });
        if let Some(id) = callback_id
            && let Some(record) = self.event_callbacks.records.get_mut(&id)
        {
            record.resource_initiator = resource_initiator;
        }
        self.ensure_inline_handlers(target);
        let world = super::isolated_window_world_for_context(scope.get_current_context());
        if let Some(previous) = self.events.set_handler(
            target,
            event_type,
            world,
            callback_id.map(crate::host::HandlerValue::Compiled),
        ) {
            self.release_event_callback(previous);
        }
    }

    pub(crate) fn registered_event_handler_property_value<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> Option<v8::Local<'s, v8::Value>> {
        use crate::host::HandlerValue;
        let world = super::isolated_window_world_for_context(scope.get_current_context());
        match self.events.handler(target, event_type, world) {
            Some(HandlerValue::Compiled(id)) => self.event_callback_value(scope, id),
            Some(HandlerValue::Uncompiled(_)) => None,
            Some(HandlerValue::Null) | None => Some(v8::null(scope).into()),
        }
    }

    pub(crate) fn register_event_callback<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
    ) -> EventCallbackId {
        let callback =
            WebIdlCallbackInterface::new(scope, callback, relevant_context, incumbent_context);
        self.register_webidl_event_callback(scope, callback)
    }

    /// Registers an already converted EventListener callback.
    ///
    /// EventTarget-like surfaces whose target storage is not the DOM event
    /// registry (for example AbortSignal) still share this callback residence.
    /// Their target-specific store owns ordering/options and keeps only the
    /// returned id.
    pub(crate) fn register_webidl_event_callback(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        callback: WebIdlCallbackInterface,
    ) -> EventCallbackId {
        self.register_event_callback_with_kind(scope, callback, EventCallbackKind::Listener)
    }

    pub(crate) fn register_event_handler_callback<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
    ) -> EventCallbackId {
        let callback =
            WebIdlCallbackInterface::new(scope, callback, relevant_context, incumbent_context);
        self.register_event_callback_with_kind(scope, callback, EventCallbackKind::Handler)
    }

    fn register_event_callback_with_kind(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        callback: WebIdlCallbackInterface,
        kind: EventCallbackKind,
    ) -> EventCallbackId {
        let relevant_context = callback.relevant_context(scope);
        // A stored non-callable handler has no invocation realm. Its value
        // remains on the target when the object's creation realm retires.
        let has_callback_realm =
            kind != EventCallbackKind::Handler || callback.callable_at_conversion();
        let registration_identity = has_callback_realm
            .then(|| self.window_execution_context_identity_for_v8_context(scope, relevant_context))
            .flatten();
        let relevant_identity = has_callback_realm
            .then(|| self.event_callback_identity_for_context(scope, relevant_context))
            .flatten();
        #[cfg(test)]
        let incumbent_identity = {
            let incumbent_context = callback.incumbent_context(scope);
            self.event_callback_identity_for_context(scope, incumbent_context)
        };
        let id = self.event_callbacks.allocate_id();
        let previous = self.event_callbacks.records.insert(
            id,
            EventCallbackRecord {
                callback,
                kind,
                resource_initiator: None,
                relevant_identity,
                registration_identity,
                #[cfg(test)]
                incumbent_identity,
            },
        );
        debug_assert!(previous.is_none());
        id
    }

    pub(crate) fn capture_event_callback_initiator(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: EventCallbackId,
    ) {
        let initiator = crate::resource_initiator::CallbackInitiator::capture(scope);
        if let Some(record) = self.event_callbacks.records.get_mut(&id) {
            record.resource_initiator = Some(initiator);
        }
    }

    pub(crate) fn release_event_callback(&mut self, id: EventCallbackId) {
        self.event_callbacks.records.remove(&id);
    }

    pub(in crate::native_bridge) fn clear_event_callbacks_for_document_replacement(
        &mut self,
        document_handle: crate::document_runtime::DomHandle,
        clear_window: bool,
    ) {
        let retired =
            self.clear_event_state_for_document_replacement(document_handle, clear_window);
        self.release_retired_event_callbacks(retired);
    }

    fn release_retired_event_callbacks(&mut self, retired: HashSet<EventCallbackId>) {
        for callback_id in retired {
            self.unregister_abort_target_listener(callback_id);
            self.release_event_callback(callback_id);
        }
    }

    pub(crate) fn event_callback_matches<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: EventCallbackId,
        callback: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.event_callbacks
            .records
            .get(&id)
            .is_some_and(|record| record.callback.matches(scope, callback))
    }

    pub(crate) fn event_callback_value<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: EventCallbackId,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.event_callbacks
            .records
            .get(&id)
            .map(|record| record.callback.value(scope))
    }

    #[cfg(test)]
    pub(crate) fn event_callback_identities_for_test(
        &self,
        id: EventCallbackId,
    ) -> Option<(
        Option<WindowExecutionContextIdentity>,
        Option<WindowExecutionContextIdentity>,
    )> {
        self.event_callbacks
            .records
            .get(&id)
            .map(|record| (record.relevant_identity, record.incumbent_identity))
    }

    pub(crate) fn prepare_event_callback(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: EventCallbackId,
    ) -> Option<PreparedEventCallback> {
        let record = self.event_callbacks.records.get(&id)?;
        if record
            .registration_identity
            .is_some_and(|identity| !self.window_execution_context_identity_is_current(identity))
        {
            return None;
        }
        let relevant_context = record.callback.relevant_context(scope);
        let relevant_host = self.event_callback_host_for_context(relevant_context)?;
        if record.relevant_identity.is_some_and(|identity| {
            !unsafe { &*relevant_host }.window_execution_context_identity_is_current(identity)
        }) {
            return None;
        }
        Some(PreparedEventCallback {
            callback: record.callback.prepare(scope),
            kind: record.kind,
            resource_initiator: record.resource_initiator.clone(),
            relevant_identity: record.relevant_identity,
            relevant_host,
        })
    }

    pub(in crate::native_bridge::context_host) fn retire_event_callbacks_matching(
        &mut self,
        matches: impl Fn(WindowExecutionContextIdentity) -> bool,
    ) {
        let retired = self.event_callbacks.take_matching(matches);
        if retired.is_empty() {
            return;
        }
        self.events.remove_callback_registrations(&retired);
        for callback_id in retired {
            self.unregister_abort_target_listener(callback_id);
        }
    }
}
