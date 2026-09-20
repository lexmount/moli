use super::PageScriptHost;
use crate::{
    context_bootstrap::{
        EventHandlerType, apply_event_handler_return_value,
        error_event_handler_arguments, event_is_error_event,
        event_target_dispatch::begin_at_target,
    },
    document_runtime::DomHandle,
    document_runtime::EventTargetHandle,
    exception_reporting::invoke_event_handler,
    frame_owner_model::{FrameDocumentTaskOwner, LocalWindowId},
    host::{
        ChildWindowEventTarget, DispatchStatus, create_host_event, event_dispatch_status,
        invoke_prepared_before_unload_event_handler, invoke_prepared_event_callback,
    },
    native_bridge::{
        ACTIVE_CHILD_WINDOW_HANDLE_SLOT, EventCallbackId, PreparedEventCallback,
        element::EventAttributeHandlerScope, element::compile_event_attribute_handler_for_owner,
    },
    util::{get_private_value, set_private_value, v8_string, v8str},
    v8_execution_watchdog::V8ExecutionWatchdog,
};
use moli_webapi::events::state::EventState;

impl PageScriptHost {
    pub(crate) fn current_child_window_event_target(
        &self,
        child_handle: DomHandle,
    ) -> Option<ChildWindowEventTarget> {
        let owner = self.frame_owner_current_child_snapshot(child_handle)?;
        Some(ChildWindowEventTarget::new(
            child_handle,
            FrameDocumentTaskOwner::new(
                owner.scheduler_lane_id,
                owner.local_window_id,
                owner.document_id,
            ),
        ))
    }

    pub(crate) fn child_window_event_target_is_current(
        &self,
        target: ChildWindowEventTarget,
    ) -> bool {
        self.frame_owner_store
            .child_document_task_owner_is_current(target.child_handle(), target.owner())
    }

    pub(crate) fn child_window_event_target_wrapper<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: ChildWindowEventTarget,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if !self.child_window_event_target_is_current(target) {
            return None;
        }
        let current_context = scope.get_current_context();
        let current_global = current_context.global(scope);
        if self
            .window_execution_context_identity_for_v8_context(scope, current_context)
            .is_some_and(|identity| {
                identity.owner()
                    == crate::native_bridge::WindowExecutionContextOwner::Frame(
                        target.owner().local_window_id,
                    )
                    && identity.dispatch_scope()
                        == crate::native_bridge::OwnerDispatchScope::Child(target.child_handle())
            })
        {
            return Some(current_global);
        }
        self.existing_child_browsing_context_window_wrapper(scope, target.child_handle())
            .or_else(|| self.child_browsing_context_window_wrapper(scope, target.child_handle()))
    }

    pub(crate) fn dispatch_child_document_event_for_owner<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
        document: v8::Local<'s, v8::Object>,
        event_type: &str,
        bubbles: bool,
        cancelable: bool,
    ) -> bool {
        let Some(snapshot) = self.frame_owner_current_child_snapshot(child_handle) else {
            return false;
        };
        if snapshot.scheduler_lane_id != owner.scheduler_lane_id
            || snapshot.local_window_id != owner.local_window_id
            || snapshot.document_id != owner.document_id
            || self.child_browsing_context_document_handle(child_handle)
                != Some(snapshot.document_handle)
        {
            return false;
        }
        let Ok(event) = create_host_event(
            scope,
            event_type,
            document.into(),
            document.into(),
            bubbles,
            cancelable,
        ) else {
            return false;
        };
        let host_ptr = self as *mut PageScriptHost;
        self.dispatch_public_event(
            scope,
            host_ptr,
            EventTargetHandle::Node(snapshot.document_handle),
            event,
        )
        .is_ok()
    }

    pub(crate) fn dispatch_child_window_event<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
        event_type: &str,
        event: v8::Local<'s, v8::Object>,
    ) {
        self.dispatch_child_window_event_with_target_override(
            scope, handle, event_type, event, false,
        );
    }

    pub(crate) fn dispatch_child_window_event_with_target_override<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
        event_type: &str,
        event: v8::Local<'s, v8::Object>,
        legacy_target_override: bool,
    ) {
        if !self.child_window_event_requires_runtime_dispatch(handle, event_type) {
            return;
        };
        let dispatch_target = EventTargetHandle::ChildWindow(dispatch_target);
        if !self.child_window_proxy_records.has_live_window(handle) {
            self.ensure_inline_handlers(dispatch_target);
            if !self.events.has_listener(dispatch_target, event_type) {
                return;
            }
        }
        let Some(window) = self
            .existing_child_browsing_context_window_wrapper(scope, handle)
            .or_else(|| self.child_browsing_context_window_wrapper(scope, handle))
        else {
            return;
        };
        let Some(dispatch_target) = self.current_child_window_event_target(handle) else {
            return;
        };
        let previous_active_child_window = enter_child_window_event_dispatch(scope, handle);
        self.push_child_subresource_request_scope(handle);
        // The legacy flag changes event.target, while dispatch still takes
        // place at Window. Script dispatch never sets this flag.
        let target = if legacy_target_override {
            self.existing_child_browsing_context_document_wrapper(scope, handle)
                .unwrap_or(window)
        } else {
            window
        };
        let state = EventState::new(scope, event);
        if begin_at_target(scope, target, window, state) {
            ListenerDispatch::new(scope, self).invoke_at_target(
                scope,
                dispatch_target,
                false,
                event_type,
                state,
            );
        }
        state.finish(scope);
        self.pop_child_subresource_request_scope();
        restore_child_window_event_dispatch(scope, previous_active_child_window);
    }

    fn child_window_event_dispatch_slots(
        &self,
        handle: DomHandle,
        event_type: &str,
        registration_kind: Option<ChildWindowEventRegistrationKind>,
        capture: Option<bool>,
    ) -> Vec<ChildWindowEventDispatchSlot> {
        self.child_window_event_listeners
            .get(&handle)
            .and_then(|target_map| target_map.get(event_type))
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        registration_kind.is_none_or(|registration_kind| {
                            entry.registration_kind == registration_kind
                        })
                    })
                    .filter(|entry| capture.is_none_or(|capture| entry.capture == capture))
                    .map(|entry| ChildWindowEventDispatchSlot {
                        registration_id: entry.registration_id,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn prepare_child_window_event_listener_invocation(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        event_type: &str,
        slot: ChildWindowEventDispatchSlot,
    ) -> Option<ReadyChildWindowEventListenerInvocation> {
        let entry = self
            .child_window_event_listeners
            .get(&handle)
            .and_then(|target_map| target_map.get(event_type))?
            .iter()
            .find(|entry| entry.registration_id == slot.registration_id)?;
        let snapshot = ChildWindowEventListenerSnapshot {
            callback_id: entry.callback_id,
            registration_kind: entry.registration_kind,
            local_window_id: entry.local_window_id,
            once: entry.once,
        };
        let target = self.current_child_window_event_target(handle)?;
        if snapshot.local_window_id != Some(target.owner().local_window_id) {
            return None;
        }
        let callback = self.prepare_event_callback(scope, snapshot.callback_id)?;
        Some(ReadyChildWindowEventListenerInvocation {
            registration_id: entry.registration_id,
            registration_kind: snapshot.registration_kind,
            once: snapshot.once,
            target,
            callback,
        })
    }

    fn invoke_ready_child_window_event_listener<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        ready: ReadyChildWindowEventListenerInvocation,
        event_type: &str,
        event: v8::Local<'s, v8::Object>,
    ) -> (bool, Option<v8::Global<v8::Value>>) {
        if !self.child_window_event_target_is_current(ready.target) {
            return (false, None);
        }
        if ready.registration_kind == ChildWindowEventRegistrationKind::EventHandlerProperty
            && event_type == "beforeunload"
        {
            invoke_prepared_before_unload_event_handler(
                scope,
                self as *mut PageScriptHost,
                EventTargetHandle::ChildWindow(ready.target),
                false,
                event_type,
                &format!("child window {event_type} listener"),
                ready.callback,
                event,
            );
            return (true, None);
        }
        let arguments = child_window_event_callback_arguments(
            scope,
            ready.registration_kind,
            event_type,
            event,
        );
        let returned = invoke_prepared_event_callback(
            scope,
            self as *mut PageScriptHost,
            false,
            event_type,
            &format!("child window {event_type} listener"),
            ready.callback,
            EventTargetHandle::ChildWindow(ready.target),
            event,
            &arguments,
        );
        (true, returned)
    }

    pub(crate) fn with_child_window_event_dispatch<'s, 'i, R>(
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        invoke: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> R,
    ) -> R {
        let previous = enter_child_window_event_dispatch(scope, handle);
        unsafe { &mut *host_ptr }.push_child_subresource_request_scope(handle);
        let result = invoke(scope);
        unsafe { &mut *host_ptr }.pop_child_subresource_request_scope();
        restore_child_window_event_dispatch(scope, previous);
        result
    }

    pub(in crate::native_bridge::context_host) fn clear_child_window_event_listeners(
        &mut self,
        handle: DomHandle,
    ) {
        self.clear_child_window_listeners_matching(|child| child == handle);
    }

    pub(in crate::native_bridge::context_host) fn clear_child_window_listeners_matching(
        &mut self,
        should_clear: impl Fn(DomHandle) -> bool,
    ) {
        let callbacks = self.events.clear_targets_matching(
            |target| matches!(target, ListenerTarget::ChildWindow(child, _) if should_clear(child)),
        );
        for callback_id in callbacks {
            self.unregister_abort_target_listener(callback_id);
            self.release_event_callback(callback_id);
        }
    }

    #[cfg(test)]
    pub(crate) fn child_window_event_callback_identities_for_test(
        &self,
        handle: DomHandle,
        event_type: &str,
    ) -> Vec<(
        Option<crate::native_bridge::WindowExecutionContextIdentity>,
        Option<crate::native_bridge::WindowExecutionContextIdentity>,
    )> {
        let Some(target) = self.current_child_window_event_target(handle) else {
            return Vec::new();
        };
        self.events
            .callback_ids(EventTargetHandle::ChildWindow(target), event_type)
            .filter_map(|id| self.event_callback_identities_for_test(id))
            .collect()
    }
}

fn child_window_event_type_from_handler_name(name: &str) -> Option<&str> {
    name.strip_prefix("on")
        .filter(|event_type| !event_type.is_empty())
}

fn child_window_event_callback_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registration_kind: ChildWindowEventRegistrationKind,
    event_type: &str,
    event: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Value>> {
    if registration_kind == ChildWindowEventRegistrationKind::EventHandlerProperty
        && event_type == "error"
        && let Some(arguments) = error_event_handler_arguments(scope, event)
    {
        arguments.to_vec()
    } else {
        vec![event.into()]
    }
}

fn apply_child_window_event_handler_return<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    event: v8::Local<'s, v8::Object>,
    returned: Option<v8::Global<v8::Value>>,
) {
    let Some(returned) = returned else {
        return;
    };
    let returned = v8::Local::new(scope, returned);
    let handler_type = if event_type == "error" && event_is_error_event(scope, event) {
        EventHandlerType::OnErrorEventHandler
    } else {
        EventHandlerType::EventHandler
    };
    apply_event_handler_return_value(scope, event, returned, handler_type);
}

fn install_child_body_load_attribute_handler_if_needed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &mut PageScriptHost,
    handle: DomHandle,
) {
    let Some(source) = host
        .child_browsing_context_document_handle(handle)
        .and_then(|document| {
            host.dom_host()
                .elements_by_tag_name(document, "body", false)
                .into_iter()
                .next()
        })
        .and_then(|body| host.dom_host().get_attribute(body, "onload"))
        .filter(|source| !source.trim().is_empty())
    else {
        return;
    };
    let Ok(context) = host.ensure_prebootstrapped_child_default_context(scope, handle) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(window) = host.child_window_proxy_records.live_window(scope, handle) else {
        return;
    };
    if let Some(current) = window.get(scope, v8str(scope, "onload").into())
        && !current.is_null_or_undefined()
    {
        return;
    }
    let host_ptr: *mut PageScriptHost = host;
    let Some(handler) = compile_event_attribute_handler_for_owner(
        scope,
        host_ptr,
        OwnerDispatchScope::Child(handle),
        source.as_ref(),
        EventAttributeHandlerScope::ChildWindow,
    ) else {
        let _ = window.set(scope, v8str(scope, "onload").into(), v8::null(scope).into());
        return;
    };
    let _ = window.set(scope, v8str(scope, "onload").into(), handler.into());
}

fn enter_child_window_event_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: DomHandle,
) -> v8::Local<'s, v8::Value> {
    let global = scope.get_current_context().global(scope);
    let previous = get_private_value(scope, global, ACTIVE_CHILD_WINDOW_HANDLE_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let handle_value = v8::BigInt::new_from_u64(scope, handle.index() as u64);
    set_private_value(
        scope,
        global,
        ACTIVE_CHILD_WINDOW_HANDLE_SLOT,
        handle_value.into(),
    );
    previous
}

fn restore_child_window_event_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: v8::Local<'s, v8::Value>,
) {
    let global = scope.get_current_context().global(scope);
    set_private_value(scope, global, ACTIVE_CHILD_WINDOW_HANDLE_SLOT, previous);
}
