use super::*;

impl PageScriptHost {
    pub(crate) fn is_abort_signal<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        signal: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.bridge.abort.is_signal_object(scope, signal)
    }

    pub(crate) fn abort_signal_aborted<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        signal: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.bridge.abort.signal_aborted(scope, signal)
    }

    pub(crate) fn abort_signal_reason<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        signal: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.bridge.abort.signal_reason(scope, signal)
    }

    pub(crate) fn register_abort_target_listener<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        signal: v8::Local<'s, v8::Object>,
        wrapper: v8::Local<'s, v8::Object>,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl crate::event_listener_args::EventTypeKey + ?Sized),
        callback_id: EventCallbackId,
        capture: bool,
    ) {
        let foreign_signal = if let crate::document_runtime::EventTargetHandle::Node(_) = target
            && let Some(owner) = signal
                .get_creation_context(scope)
                .and_then(crate::util::context_host_ptr_from_context_slot)
            && !std::ptr::eq(owner, self)
        {
            Some((&mut unsafe { &mut *owner }.bridge.abort, wrapper))
        } else {
            None
        };
        self.bridge.abort.register_target_listener(
            scope,
            signal,
            target,
            event_type,
            callback_id,
            capture,
            foreign_signal,
        );
    }

    pub(crate) fn register_abort_signal_algorithm<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        signal: v8::Local<'s, v8::Object>,
        algorithm: v8::Local<'s, v8::Function>,
    ) -> bool {
        self.bridge
            .abort
            .register_abort_algorithm(scope, signal, algorithm)
    }

    pub(crate) fn unregister_abort_signal_algorithm<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        signal: v8::Local<'s, v8::Object>,
        algorithm: v8::Local<'s, v8::Function>,
    ) -> bool {
        self.bridge
            .abort
            .unregister_abort_algorithm(scope, signal, algorithm)
    }

    pub(crate) fn unregister_abort_target_listener(&mut self, callback_id: EventCallbackId) {
        self.bridge.abort.unregister_target_listener(callback_id);
    }

    pub(crate) fn remove_registered_event_listener_by_id(
        &mut self,
        target: crate::document_runtime::EventTargetHandle,
        event_type: &(impl crate::event_listener_args::EventTypeKey + ?Sized),
        callback_id: EventCallbackId,
        capture: bool,
    ) {
        let removed = self
            .events
            .remove_listener_by_id(target, event_type, callback_id, capture);
        if removed {
            self.unregister_abort_target_listener(callback_id);
            self.release_event_callback(callback_id);
        }
    }
}
