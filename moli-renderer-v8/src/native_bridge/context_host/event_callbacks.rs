use super::{PageScriptHost, WindowExecutionContextIdentity};
use crate::document_runtime::{DomHandle, EventTargetHandle};
use crate::util::context_host_ptr_from_context_slot;
use moli_dom::native::oilpan::RetiredNodes;
use moli_webidl_callback::{PreparedWebIdlCallbackInterface, WebIdlCallbackInterface};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct EventCallbackId(u64);

// Registration metadata must not root a callback that captures its target.
// The managed node traces the object. Invocation still takes a strong snapshot.
enum StoredCallback {
    Root(WebIdlCallbackInterface),
    Node {
        target: DomHandle,
        object: v8::Weak<v8::Object>,
        relevant: v8::Global<v8::Context>,
        incumbent: v8::Global<v8::Context>,
        callable: bool,
    },
}

impl StoredCallback {
    fn relevant_context<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Context> {
        match self {
            Self::Root(callback) => callback.relevant_context(scope),
            Self::Node { relevant, .. } => v8::Local::new(scope, relevant),
        }
    }

    fn value<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Value>> {
        match self {
            Self::Root(callback) => Some(callback.value(scope)),
            Self::Node { object, .. } => Some(object.to_local(scope)?.into()),
        }
    }

    fn prepare(&self, scope: &mut v8::PinScope<'_, '_>) -> Option<PreparedWebIdlCallbackInterface> {
        match self {
            Self::Root(callback) => Some(callback.prepare(scope)),
            Self::Node {
                object,
                relevant,
                incumbent,
                callable,
                ..
            } => {
                let object = object.to_local(scope)?;
                let relevant = v8::Local::new(scope, relevant);
                let incumbent = v8::Local::new(scope, incumbent);
                Some(PreparedWebIdlCallbackInterface::new(
                    scope, object, relevant, incumbent, *callable,
                ))
            }
        }
    }
}

struct EventCallbackRecord {
    callback: StoredCallback,
    resource_initiator: Option<crate::resource_initiator::CallbackInitiator>,
    // The identity is scoped to the callback's host, which may differ from
    // the registry storing this record after adoption or a cross-Page setter.
    foreign: bool,
    relevant_identity: Option<WindowExecutionContextIdentity>,
    #[cfg(test)]
    incumbent_identity: Option<WindowExecutionContextIdentity>,
}

impl EventCallbackRecord {
    fn is_current(&self, scope: &mut v8::PinScope<'_, '_>, host: &PageScriptHost) -> bool {
        let owner = if self.foreign {
            let Some(owner) =
                context_host_ptr_from_context_slot(self.callback.relevant_context(scope))
            else {
                return false;
            };
            // The context slot checks the original host's lifetime on access.
            unsafe { &*owner }
        } else {
            host
        };
        self.relevant_identity
            .is_none_or(|id| owner.window_execution_context_identity_is_current(id))
    }
}

pub(crate) struct PreparedEventCallback {
    callback: PreparedWebIdlCallbackInterface,
    resource_initiator: Option<crate::resource_initiator::CallbackInitiator>,
    relevant_identity: Option<WindowExecutionContextIdentity>,
}

impl PreparedEventCallback {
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

    pub(crate) fn is_callable(&self) -> bool {
        self.callback.callable_at_conversion()
    }
}

#[derive(Default)]
pub(super) struct EventCallbackRegistry {
    next_id: u64,
    records: HashMap<EventCallbackId, EventCallbackRecord>,
}

impl EventCallbackRegistry {
    fn allocate_id(&mut self) -> EventCallbackId {
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("event callback id overflow");
        EventCallbackId(self.next_id)
    }

    fn matching(
        &self,
        matches: impl Fn(WindowExecutionContextIdentity) -> bool,
    ) -> HashSet<EventCallbackId> {
        self.records
            .iter()
            .filter_map(|(&id, record)| {
                (!record.foreign && record.relevant_identity.is_some_and(&matches)).then_some(id)
            })
            .collect()
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn retire_oilpan_listeners(&mut self, dead: &RetiredNodes) {
        for id in self.events.retire_nodes(dead) {
            self.unregister_abort_target_listener(id);
            self.event_callbacks.records.remove(&id);
        }
        self.events.release_unused_capacity();
        let records = &mut self.event_callbacks.records;
        if records.capacity() > 1024 && records.len() < records.capacity() / 4 {
            records.shrink_to_fit();
        }
    }

    fn trace_node_listener(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: EventTargetHandle,
        id: EventCallbackId,
        callback: v8::Local<'_, v8::Object>,
    ) {
        let EventTargetHandle::Node(node) = target else {
            return;
        };
        let context = scope.get_current_context();
        let isolated = super::isolated_window_world_for_context(context).is_some();
        let primary = self.is_page_default_context(context);
        let record = self.event_callbacks.records.get_mut(&id).unwrap();
        let StoredCallback::Root(root) = &record.callback else {
            return;
        };
        let relevant = root.relevant_context(scope);
        let incumbent = root.incumbent_context(scope);
        // A listener installed through an adopted wrapper has the same
        // lifetime as one transferred by adopt_node_listeners. The target's
        // graph owns the edge. Dispatch still checks the original realm.
        if record.foreign {
            if record.relevant_identity.is_none()
                || crate::util::page_context_is_detached_document(relevant)
            {
                return;
            }
        } else if (!primary && !isolated)
            || (isolated
                && (record.relevant_identity.is_none()
                    || crate::util::page_context_is_detached_document(context)))
            || relevant != context
            || incumbent != context
        {
            return;
        }
        if !self
            .bridge
            .identity
            .trace_listener(scope, node, callback, id)
        {
            return;
        }
        record.callback = StoredCallback::Node {
            target: node,
            object: v8::Weak::new(scope, callback),
            relevant: v8::Global::new(scope, relevant),
            incumbent: v8::Global::new(scope, incumbent),
            callable: root.callable_at_conversion(),
        };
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
            let new_id = self.event_callbacks.allocate_id();
            if let StoredCallback::Node {
                target,
                object,
                relevant,
                incumbent,
                ..
            } = &mut record.callback
            {
                let object = object
                    .to_local(scope)
                    .expect("live node traces its listeners");
                // Install the destination edge while the old node and the
                // callback are still rooted. A closure may capture its target.
                if self
                    .bridge
                    .identity
                    .trace_listener(scope, new_node, object, new_id)
                {
                    *target = new_node;
                } else {
                    let relevant = v8::Local::new(scope, &*relevant);
                    let incumbent = v8::Local::new(scope, &*incumbent);
                    record.callback = StoredCallback::Root(WebIdlCallbackInterface::new(
                        scope, object, relevant, incumbent,
                    ));
                }
                source
                    .bridge
                    .identity
                    .remove_listener_link(old_node, old_id);
            }
            // Only the callback storage key changes. Never look up the source
            // realm's token in the destination Page's context table.
            record.foreign =
                context_host_ptr_from_context_slot(record.callback.relevant_context(scope))
                    .is_none_or(|owner| !std::ptr::eq(owner, self));
            self.event_callbacks.records.insert(new_id, record);
            self.bridge.abort.adopt_target_listener(
                scope,
                &mut source.bridge.abort,
                old_id,
                new_id,
                new_node,
                wrapper,
            );
            new_id
        });
        self.events.install_adopted_node(new_node, registrations);
    }

    pub(crate) fn register_target_event_listener<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &str,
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
        self.trace_node_listener(scope, target, callback_id, callback);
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
                id, event_type, ?target, capture, passive,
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
        event_type: &str,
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
        event_type: &str,
        handler: Option<v8::Local<'s, v8::Function>>,
    ) {
        let resource_initiator =
            handler.map(|_| crate::resource_initiator::CallbackInitiator::capture(scope));
        let relevant_context = handler
            .and_then(|handler| v8::Local::<v8::Object>::from(handler).get_creation_context(scope))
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
    }

    pub(crate) fn set_registered_content_attribute_event_handler_property<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &str,
        handler: Option<v8::Local<'s, v8::Function>>,
        target_context: v8::Local<'s, v8::Context>,
    ) {
        self.set_registered_event_handler_property_with_contexts(
            scope,
            target,
            event_type,
            handler,
            target_context,
            target_context,
            None,
        );
    }

    fn set_registered_event_handler_property_with_contexts<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &str,
        handler: Option<v8::Local<'s, v8::Function>>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
        resource_initiator: Option<crate::resource_initiator::CallbackInitiator>,
    ) {
        let callback_id = handler.map(|handler| {
            let id = self.register_event_callback(
                scope,
                handler.into(),
                relevant_context,
                incumbent_context,
            );
            self.trace_node_listener(scope, target, id, handler.into());
            id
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
        let identity =
            |scope: &mut v8::PinScope<'_, '_>, context| match context_host_ptr_from_context_slot(
                context,
            ) {
                Some(owner) if !std::ptr::eq(owner, self) => {
                    let owner = unsafe { &*owner };
                    (
                        true,
                        owner.window_execution_context_identity_for_access_check(context),
                    )
                }
                None if crate::util::page_context_is_disconnected(context) => (true, None),
                _ => (
                    false,
                    self.window_execution_context_identity_for_v8_context(scope, context),
                ),
            };
        let relevant_context = callback.relevant_context(scope);
        let (foreign, relevant_identity) = identity(scope, relevant_context);
        #[cfg(test)]
        let incumbent_identity = {
            let context = callback.incumbent_context(scope);
            identity(scope, context).1
        };
        let id = self.event_callbacks.allocate_id();
        let previous = self.event_callbacks.records.insert(
            id,
            EventCallbackRecord {
                callback: StoredCallback::Root(callback),
                resource_initiator: None,
                foreign,
                relevant_identity,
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
        if let Some(EventCallbackRecord {
            callback: StoredCallback::Node { target, .. },
            ..
        }) = self.event_callbacks.records.remove(&id)
        {
            self.bridge.identity.remove_listener_link(target, id);
        }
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
            .and_then(|record| record.callback.value(scope))
            .is_some_and(|value| value.strict_equals(callback.into()))
    }

    pub(crate) fn event_callback_value<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: EventCallbackId,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.event_callbacks
            .records
            .get(&id)
            .and_then(|record| record.callback.value(scope))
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
        if !record.is_current(scope, self) {
            return None;
        }
        Some(PreparedEventCallback {
            callback: record.callback.prepare(scope)?,
            resource_initiator: record.resource_initiator.clone(),
            relevant_identity: record.relevant_identity,
        })
    }

    pub(in crate::native_bridge::context_host) fn retire_event_callbacks_matching(
        &mut self,
        matches: impl Fn(WindowExecutionContextIdentity) -> bool,
    ) {
        let retired = self.event_callbacks.matching(matches);
        if retired.is_empty() {
            return;
        }
        self.events.remove_callback_registrations(&retired);
        // Release through the same path as removeEventListener so the
        // owning node also drops its traced edge into the retiring realm.
        self.release_retired_event_callbacks(retired);
    }
}
