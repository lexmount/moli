//! Exact Realm ownership for observer callback functions.
//!
//! An observer and its callback can originate in different Window realms. The
//! observer controller owns batching and delivery, while this residence keeps
//! both realm identities beside the Web IDL callback-function value. A
//! delivery is valid only while both identities are current.

use moli_webidl_callback::WebIdlCallbackFunction;

use crate::{
    native_bridge::{
        PageScriptHost, RuntimeObservableContextToken, WindowExecutionContextIdentity,
        WindowExecutionContextOwner,
    },
    util::{get_private_object, set_private_value},
    v8_traced_webidl_callback::V8TracedWebIdlCallbackFunction,
    webidl_callback_execution::PreparedWebIdlCallbackExecution,
};

const CALLBACK_SLOT: &str = "__lmObserverCallback";

/// The object owns the callback and its realm anchors. Holding the ID
/// and the weak reference here cannot keep an observer closure alive.
/// Active registrations root their object separately from this metadata.
pub(super) struct ObserverCallback {
    observer: v8::Weak<v8::Object>,
    relevant_identity: Option<WindowExecutionContextIdentity>,
    observer_identity: Option<WindowExecutionContextIdentity>,
}

impl ObserverCallback {
    pub(super) fn document_target(
        &self,
        host: &PageScriptHost,
    ) -> Option<crate::native_bridge::WindowDocumentTaskTarget> {
        let observer = self.observer_identity?;
        let callback = self.relevant_identity?;
        if !host.window_execution_context_identity_is_current(observer)
            || !host.window_execution_context_identity_is_current(callback)
        {
            return None;
        }
        host.current_window_document_task_target_for_dispatch_scope(observer.dispatch_scope())
    }

    pub(super) fn new(
        scope: &mut v8::PinScope<'_, '_>,
        host: &PageScriptHost,
        observer: v8::Local<'_, v8::Object>,
        callback: WebIdlCallbackFunction,
    ) -> Self {
        let observer_identity = observer.get_creation_context(scope).and_then(|context| {
            host.window_execution_context_identity_for_v8_context(scope, context)
        });
        let relevant = callback.relevant_context(scope);
        let relevant_identity =
            host.window_execution_context_identity_for_v8_context(scope, relevant);
        let carrier = V8TracedWebIdlCallbackFunction::for_observer(scope, callback).into_object();
        set_private_value(scope, observer, CALLBACK_SLOT, carrier.into());
        Self {
            observer: v8::Weak::new(scope, observer),
            relevant_identity,
            observer_identity,
        }
    }

    pub(super) fn is_dead(&self) -> bool {
        self.observer.is_empty()
    }

    pub(super) fn owner<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.observer.to_local(scope)
    }

    pub(super) fn prepare(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> Option<PreparedWebIdlCallbackExecution> {
        let observer_identity = self.observer_identity?;
        let relevant_identity = self.relevant_identity?;
        let observer = self.observer.to_local(scope)?;
        let carrier = get_private_object(scope, observer, CALLBACK_SLOT)?;
        let traced = V8TracedWebIdlCallbackFunction::from_object(carrier);
        let initiator = traced.resource_initiator(scope);
        let callback = traced.prepare(scope);
        PreparedWebIdlCallbackExecution::window(
            scope,
            callback,
            host_ptr,
            Some(observer_identity),
            relevant_identity,
        )
        .map(|execution| execution.with_resource_initiator(initiator))
    }

    pub(super) fn is_owned_by(&self, owner: WindowExecutionContextOwner) -> bool {
        self.observer_identity
            .is_some_and(|identity| identity.owner() == owner)
            || self
                .relevant_identity
                .is_some_and(|identity| identity.owner() == owner)
    }

    pub(super) fn belongs_to_context_token(
        &self,
        context_token: RuntimeObservableContextToken,
    ) -> bool {
        self.observer_identity
            .is_some_and(|identity| identity.realm_token() == context_token)
            || self
                .relevant_identity
                .is_some_and(|identity| identity.realm_token() == context_token)
    }
}
