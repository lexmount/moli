use std::{cell::RefCell, mem::ManuallyDrop, ops::Deref, rc::Weak};

use crate::native_bridge::{
    PageScriptHost, PageScriptHostBridgeRef, RuntimeObservableContextToken,
};

use super::RendererDeferredContextHostReleaseQueue;
use super::inspector::PrebootstrappedChildInspectorContext;

/// One execution owner, created before fallible Window bootstrap and moved
/// with the Context through prebootstrap and publication. Retained JS objects
/// own their native backing separately; they never own this runtime record.
pub(crate) struct WindowRealmRuntime {
    // Always live until Drop moves it into the deferred-close queue.
    state: ManuallyDrop<WindowRealmRuntimeState>,
    deferred_releases: RendererDeferredContextHostReleaseQueue,
    closed: bool,
}

pub(crate) struct WindowRealmRuntimeState {
    pub(crate) context: v8::Global<v8::Context>,
    pub(crate) runtime_observable_context_token: RuntimeObservableContextToken,
    pub(crate) bridge_ref: Option<PageScriptHostBridgeRef>,
    prebootstrapped_child_inspector: Option<PrebootstrappedChildInspectorContext>,
    resource_owner_id: crate::resource_owner::ResourceOwnerId,
    host: Weak<RefCell<PageScriptHost>>,
    isolated: bool,
}

impl std::fmt::Debug for WindowRealmRuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowRealmRuntimeState")
            .field("realm_token", &self.runtime_observable_context_token)
            .field("isolated", &self.isolated)
            .finish_non_exhaustive()
    }
}

impl WindowRealmRuntime {
    pub(super) fn new(
        scope: &mut v8::PinScope<'_, '_, ()>,
        context: v8::Local<'_, v8::Context>,
        host: Weak<RefCell<PageScriptHost>>,
        resource_owner_id: crate::resource_owner::ResourceOwnerId,
        runtime_observable_context_token: RuntimeObservableContextToken,
        deferred_releases: RendererDeferredContextHostReleaseQueue,
        isolated: bool,
    ) -> Self {
        Self {
            state: ManuallyDrop::new(WindowRealmRuntimeState {
                context: v8::Global::new(scope, context),
                runtime_observable_context_token,
                bridge_ref: None,
                prebootstrapped_child_inspector: None,
                resource_owner_id,
                host,
                isolated,
            }),
            deferred_releases,
            closed: false,
        }
    }

    pub(super) fn install_bridge_ref(&mut self, bridge_ref: PageScriptHostBridgeRef) {
        let previous = self.state.bridge_ref.replace(bridge_ref);
        assert!(
            previous.is_none(),
            "a Window realm has one native bridge owner"
        );
    }

    pub(crate) fn mark_closed(&mut self) {
        debug_assert!(self.state.prebootstrapped_child_inspector.is_none());
        self.closed = true;
    }

    pub(crate) fn set_prebootstrapped_child_inspector(
        &mut self,
        registration: Option<PrebootstrappedChildInspectorContext>,
    ) {
        assert!(self.state.prebootstrapped_child_inspector.is_none());
        self.state.prebootstrapped_child_inspector = registration;
    }

    pub(super) fn take_prebootstrapped_child_inspector(
        &mut self,
    ) -> Option<PrebootstrappedChildInspectorContext> {
        self.state.prebootstrapped_child_inspector.take()
    }

    pub(crate) fn destroy_prebootstrapped_child_inspector<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
    ) {
        if let Some(registration) = self.take_prebootstrapped_child_inspector() {
            registration.destroy(scope, context);
        }
    }

    pub(super) fn release_bridge_ref(&mut self) {
        self.state.bridge_ref.take();
    }

    pub(super) fn context_ptr(&self) -> *const v8::Global<v8::Context> {
        &self.context
    }
}

impl Deref for WindowRealmRuntime {
    type Target = WindowRealmRuntimeState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl Drop for WindowRealmRuntime {
    fn drop(&mut self) {
        // SAFETY: new() initializes state, no method moves it, and Drop takes
        // it exactly once. The ManuallyDrop field never drops the moved state.
        let mut state = unsafe { ManuallyDrop::take(&mut self.state) };
        if !self.closed {
            // A cache replacement or bootstrap error can occur during a V8
            // callback with the host already borrowed. Drop only queues the
            // record; cleanup runs after the outer entered-isolate operation.
            // Before publication this bridge token is the only native owner
            // installed in the Context. Do not defer it past recovery of the
            // bootstrap's DocumentRuntime, which the host only borrows.
            // Published realms already own their host through the Context.
            state.bridge_ref.take();
            self.deferred_releases.defer_window_realm_close(state);
        }
    }
}

impl WindowRealmRuntimeState {
    pub(super) fn close_in_entered_isolate(mut self, isolate: &mut v8::OwnedIsolate) {
        let scope = std::pin::pin!(v8::HandleScope::new(isolate));
        let scope = &mut scope.init();
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        if let Some(registration) = self.prebootstrapped_child_inspector.take() {
            registration.destroy(scope, context);
        }
        let Some(host) = self.host.upgrade() else {
            return;
        };
        let host_ptr = host.as_ptr();
        let child_handle = (!self.isolated)
            .then(|| {
                crate::context_bootstrap::child_browsing_context_handle_for_current_realm_scope(
                    scope,
                )
            })
            .flatten();
        // An unpublished partial bootstrap has not acquired a Context-owned
        // native host. Its outer owner still tears down that native backing.
        if unsafe { &*host_ptr }.document_host_is_published()
            && crate::util::context_host_ptr_from_context_slot(context).is_some()
        {
            crate::util::retain_context_host_for_document_realm(
                context,
                host.clone(),
                unsafe { &*host_ptr }.deferred_context_host_release_queue(),
            );
            crate::native_bridge::clear_context_wrapper_cache_for_teardown(scope, false);
        }
        {
            let host = &mut *host.borrow_mut();
            host.retire_window_realm_resources(self.runtime_observable_context_token);
            if self.isolated {
                host.retire_isolated_window_execution_context(
                    self.runtime_observable_context_token,
                    self.resource_owner_id,
                );
            } else {
                host.retire_window_execution_contexts_for_context_token(
                    self.runtime_observable_context_token,
                    Some(self.resource_owner_id),
                );
            }
        }
        if self.isolated {
            unsafe { &*host_ptr }.detach_isolated_proxy_after_aborted_context(scope, context);
        } else if let Some(handle) = child_handle {
            let owns_current_proxy = unsafe { &*host_ptr }
                .existing_child_browsing_context_window_wrapper(scope, handle)
                .and_then(|proxy| proxy.get_creation_context(scope))
                .is_some_and(|current| current == context);
            if owns_current_proxy {
                context.detach_global();
                if !unsafe { &mut *host_ptr }
                    .preserve_child_window_proxy_between_realms(scope, handle)
                {
                    tracing::warn!(
                        child_handle = handle.index(),
                        "failed to park a child WindowProxy after aborted realm publication"
                    );
                }
            }
        }
    }
}
