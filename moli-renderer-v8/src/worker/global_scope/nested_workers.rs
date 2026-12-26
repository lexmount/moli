//! Nested worker ownership, creation snapshots and parent event delivery.

use crate::diagnostics::ErrorReportOutcome;
use crate::worker::WorkerScriptCsp;
use crate::worker::handle::{
    WorkerErrorPhase, WorkerErrorReport, WorkerMessage, WorkerToParentMessage,
};

use super::*;

pub(crate) struct NestedWorkerContext {
    pub(crate) interception_context:
        Option<crate::network::interception_output::ResourceInterceptionContext>,
    pub(crate) base_url: Url,
    pub(crate) loader: crate::network::context::WorkerResourceLoader,
    pub(crate) worker_context_runtime: crate::runtime::RendererWorkerContextRuntime,
    pub(crate) service_worker_runtime:
        Option<crate::service_worker_runtime::ServiceWorkerRuntimeService>,
    pub(crate) service_worker_client_id:
        Option<crate::service_worker_runtime::ServiceWorkerClientId>,
    pub(crate) storage_key_top_level_site: String,
    pub(crate) creator_storage_key: MoliStorageKey,
    pub(crate) creator_message_security: crate::context_bootstrap::RuntimeMessageSourceSecurity,
    pub(crate) indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub(crate) storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub(crate) creator_csp: WorkerScriptCsp,
    pub(crate) network_policy: crate::worker::handle::WorkerNetworkPolicy,
    pub(crate) policy_context: crate::types::SubresourcePolicyContext,
    pub(crate) wake_tx: mpsc::UnboundedSender<WorkerMessage>,
    pub(crate) closed_owner_error_tx: Option<mpsc::UnboundedSender<WorkerToParentMessage>>,
}

impl WorkerGlobalState {
    pub(crate) fn register_nested_worker(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        worker: v8::Local<'_, v8::Object>,
    ) -> DedicatedWorkerId {
        let worker_id = DedicatedWorkerId::new(self.next_nested_worker_id);
        self.next_nested_worker_id = self
            .next_nested_worker_id
            .checked_add(1)
            .expect("nested worker id space exhausted");
        self.nested_worker_wrappers
            .insert(worker_id, v8::Global::new(scope, worker));
        worker_id
    }

    pub(crate) fn nested_worker_context(&self) -> Option<NestedWorkerContext> {
        Some(NestedWorkerContext {
            interception_context: self.interception_context.clone(),
            base_url: self.current_script_url.clone()?,
            loader: self.loader.clone(),
            worker_context_runtime: self
                .worker_context_runtime
                .clone()
                .for_nested_dedicated_worker(),
            service_worker_runtime: self.service_worker_runtime.clone(),
            service_worker_client_id: self.service_worker_client_id,
            storage_key_top_level_site: self.storage_key.top_level_site().to_owned(),
            creator_storage_key: self.storage_key.clone(),
            creator_message_security: self.message_source_security.clone(),
            indexed_db_manager: self.indexed_db_manager.clone(),
            storage_bucket_store: self.storage_bucket_store.clone(),
            creator_csp: self.script_csp.clone(),
            network_policy: crate::worker::handle::WorkerNetworkPolicy {
                secure_context: crate::worker::WorkerSecureContextPolicy::Inherited(
                    self.secure_context,
                ),
                permission_overrides: self.permission_overrides.clone(),
                extra_http_headers: self.extra_http_headers.clone(),
                network_offline: self.network_offline,
                blocked_url_patterns: self.blocked_url_patterns.clone(),
                network_partition_key: self.network_partition_key.clone(),
                // Not tracked for nested workers yet (see K15 notes).
                hardware_concurrency_override: None,
            },
            policy_context: self.policy_context,
            wake_tx: self.worker_wake_tx.clone(),
            closed_owner_error_tx: matches!(self.global_kind, WorkerGlobalKind::Dedicated { .. })
                .then(|| self.parent_tx.clone()),
        })
    }
}

pub(in crate::worker) struct NestedWorkerDispatchResult {
    pub(in crate::worker) dispatched: bool,
    pub(in crate::worker) unhandled_error: Option<WorkerErrorReport>,
}

pub(crate) fn forget_nested_worker_context(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let mut state = state.borrow_mut();
    state.nested_worker_wrappers.remove(&worker_id).is_some()
}

pub(in crate::worker) fn close_worker_owned_nested_workers(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
) {
    let wrappers = std::mem::take(&mut state.borrow_mut().nested_worker_wrappers);
    for wrapper in wrappers.into_values() {
        let worker = v8::Local::new(scope, wrapper);
        crate::context_bootstrap::terminate_worker_handle(scope, worker);
    }
}

/// A stopped DedicatedWorker has no callbacks to cancel a descendant's
/// report. Forward the existing exception to its owner.
pub(crate) fn forward_nested_worker_error_after_owner_close(
    message: WorkerMessage,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    if let WorkerMessage::NestedWorkerEvent { message, .. } = message
        && matches!(
            message.as_ref(),
            WorkerToParentMessage::Error(WorkerErrorReport {
                phase: WorkerErrorPhase::Runtime,
                ..
            })
        )
    {
        let _ = parent_tx.send(*message);
    }
}

pub(in crate::worker) fn dispatch_nested_worker_event(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    worker_id: DedicatedWorkerId,
    message: WorkerToParentMessage,
) -> NestedWorkerDispatchResult {
    let worker = state
        .borrow()
        .nested_worker_wrappers
        .get(&worker_id)
        .map(|worker| v8::Local::new(scope, worker));

    match (worker, message) {
        (Some(worker), message @ WorkerToParentMessage::Post(_)) => {
            let has_message_delivery_listener =
                crate::context_bootstrap::worker_has_message_delivery_listener(scope, worker);
            let _ = crate::context_bootstrap::dispatch_worker_event(scope, worker, &message);
            NestedWorkerDispatchResult {
                dispatched: has_message_delivery_listener,
                unhandled_error: None,
            }
        }
        (worker, WorkerToParentMessage::Error(mut error)) => {
            let unhandled = if let Some(worker) = worker {
                crate::context_bootstrap::dispatch_worker_error_event_with_kind(
                    scope,
                    worker,
                    &error.message,
                    &error.filename,
                    error.lineno,
                    error.colno,
                    error.event_kind,
                )
            } else if error.phase == WorkerErrorPhase::Runtime {
                Some(true)
            } else {
                None
            };
            // Bootstrap failures only fire an Event at the child Worker. Only
            // uncanceled runtime errors propagate to its owner's global scope.
            let unhandled_error =
                if unhandled == Some(true) && error.phase == WorkerErrorPhase::Runtime {
                    Some(error)
                } else {
                    if let Some(unhandled) = unhandled {
                        error.complete(|| ErrorReportOutcome::from_default_prevented(!unhandled));
                    }
                    None
                };
            NestedWorkerDispatchResult {
                dispatched: worker.is_some() || unhandled_error.is_some(),
                unhandled_error,
            }
        }
        (worker, message) => NestedWorkerDispatchResult {
            dispatched: worker.is_some_and(|worker| {
                crate::context_bootstrap::dispatch_worker_event(scope, worker, &message)
            }),
            unhandled_error: None,
        },
    }
}
