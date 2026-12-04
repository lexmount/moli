//! Test-only identities for producing real ServiceWorker internal tasks.
//!
//! This module exposes pending identities already created by Web API entry
//! points. It does not settle requests, dispatch events, perform checkpoints,
//! claim Page tasks, or duplicate the Page arbiter. Complete behavior tests
//! must consume these identities through the production selected-task
//! dispatcher.

use super::ScriptVm;
use crate::service_worker_request_ids::ServiceWorkerReadyRequestId;

impl ScriptVm {
    pub(crate) fn service_worker_ready_request_for_test(
        &self,
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<(
        ServiceWorkerReadyRequestId,
        crate::native_bridge::WindowDocumentOwner,
    )> {
        self._context_host
            .borrow()
            .pending_service_worker_ready_owners_for_test()
            .into_iter()
            .find(|(_, owner)| owner.dispatch_scope() == dispatch_scope)
            .map(|(request_id, owner)| (request_id, owner.window_document_owner()))
    }

    pub(crate) fn service_worker_container_observer_for_test(
        &self,
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<(crate::native_bridge::WindowDocumentOwner, String)> {
        self._context_host
            .borrow()
            .service_worker_container_observers_for_test()
            .into_iter()
            .find(|(owner, _)| owner.dispatch_scope() == dispatch_scope)
            .map(|(owner, storage_key)| (owner.window_document_owner(), storage_key))
    }

    pub(crate) fn service_worker_subscription_for_test(
        &self,
        owner: crate::native_bridge::WindowDocumentOwner,
    ) -> Option<std::sync::Weak<crate::window_document_identity::WindowIdentity>> {
        self._context_host
            .borrow()
            .service_worker_subscription_for_test(owner)
    }

    pub(crate) fn service_worker_internal_window_client_target_for_test(
        &self,
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<crate::types::ServiceWorkerWindowClientTarget> {
        self._context_host
            .borrow()
            .service_worker_window_client_target_for_test(dispatch_scope)
    }
}
