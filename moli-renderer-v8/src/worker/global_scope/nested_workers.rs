//! Nested worker ownership, creation snapshots and parent event delivery.

use crate::content_security_policy::ContentSecurityPolicy;
use crate::diagnostics::ErrorReportOutcome;
use crate::worker::handle::{
    WorkerErrorPhase, WorkerErrorReport, WorkerMessage, WorkerToParentMessage,
};

use super::*;

pub(in crate::worker) struct NestedWorker {
    wrapper: v8::Global<v8::Object>,
    handle: Option<crate::worker::WorkerHandle>,
    script_load_cancel: Option<moli_fetch::FetchCancelHandle>,
    script_load: Option<crate::context_bootstrap::NestedWorkerScriptLoad>,
    pending_tasks: std::collections::VecDeque<crate::worker::WorkerMessage>,
}

impl Drop for NestedWorker {
    fn drop(&mut self) {
        if let Some(cancel) = self.script_load_cancel.take() {
            cancel.cancel();
        }
    }
}

#[derive(Clone)]
pub(crate) struct NestedWorkerContext {
    pub(crate) interception_context:
        Option<crate::network::interception_output::ResourceInterceptionContext>,
    pub(crate) worker_id: DedicatedWorkerId,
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
    pub(crate) module_static_import_content_security_policies: Vec<ContentSecurityPolicy>,
    pub(crate) content_security_policy_snapshot:
        crate::content_security_policy::InheritedContentSecurityPolicy,
    pub(crate) referrer_policy: Option<String>,
    pub(crate) require_trusted_types_for_script: bool,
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
        worker_id: DedicatedWorkerId,
    ) {
        self.nested_workers.insert(
            worker_id,
            NestedWorker {
                wrapper: v8::Global::new(scope, worker),
                handle: None,
                script_load_cancel: None,
                script_load: None,
                pending_tasks: Default::default(),
            },
        );
    }
}

pub(crate) fn reserve_nested_worker_context(
    state: &mut WorkerGlobalState,
) -> Option<NestedWorkerContext> {
    let base_url = state.current_script_url.clone()?;
    let worker_id = DedicatedWorkerId::new(state.next_nested_worker_id);
    state.next_nested_worker_id = state
        .next_nested_worker_id
        .checked_add(1)
        .expect("nested worker id space exhausted");
    Some(NestedWorkerContext {
        interception_context: state.interception_context.clone(),
        worker_id,
        base_url,
        loader: state.loader.clone(),
        worker_context_runtime: state.worker_context_runtime.clone().for_nested_dedicated_worker(),
        service_worker_runtime: state.service_worker_runtime.clone(),
        service_worker_client_id: state.service_worker_client_id,
        storage_key_top_level_site: state.storage_key.top_level_site().to_owned(),
        creator_storage_key: state.storage_key.clone(),
        creator_message_security: state.message_source_security.clone(),
        indexed_db_manager: state.indexed_db_manager.clone(),
        storage_bucket_store: state.storage_bucket_store.clone(),
        module_static_import_content_security_policies: state.content_security_policies.clone(),
        content_security_policy_snapshot: content_security_policy::worker_policy_snapshot(state),
        referrer_policy: state.referrer_policy.clone(),
        require_trusted_types_for_script:
            crate::content_security_policy::content_security_policy_requires_trusted_types_for_script(
                &state.content_security_policies,
            ),
        network_policy: crate::worker::handle::WorkerNetworkPolicy {
            secure_context: crate::worker::WorkerSecureContextPolicy::Inherited(state.secure_context),
            permission_overrides: state.permission_overrides.clone(),
            extra_http_headers: state.extra_http_headers.clone(),
            network_offline: state.network_offline,
            blocked_url_patterns: state.blocked_url_patterns.clone(),
            network_partition_key: state.network_partition_key.clone(),
            // Not tracked for nested workers yet (see K15 notes).
            hardware_concurrency_override: None,

        },
        policy_context: state.policy_context,
        wake_tx: state.worker_wake_tx.clone(),
        closed_owner_error_tx: matches!(state.global_kind, WorkerGlobalKind::Dedicated { .. })
            .then(|| state.parent_tx.clone()),
    })
}

pub(in crate::worker) struct NestedWorkerDispatchResult {
    pub(in crate::worker) dispatched: bool,
    pub(in crate::worker) unhandled_error: Option<WorkerErrorReport>,
}

pub(crate) fn register_nested_worker_handle(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
    handle: crate::worker::WorkerHandle,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let mut state = state.borrow_mut();
    let Some(worker) = state.nested_workers.get_mut(&worker_id) else {
        return false;
    };
    if worker.handle.is_some() {
        return false;
    }
    worker.script_load_cancel = None;
    for task in worker.pending_tasks.drain(..) {
        handle.queue_task(task);
    }
    worker.handle = Some(handle);
    true
}

pub(crate) fn begin_nested_worker_script_load(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
    cancel: moli_fetch::FetchCancelHandle,
    load: crate::context_bootstrap::NestedWorkerScriptLoad,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let mut state = state.borrow_mut();
    let Some(worker) = state.nested_workers.get_mut(&worker_id) else {
        return false;
    };
    worker.script_load_cancel = Some(cancel);
    worker.script_load = Some(load);
    true
}

pub(crate) fn take_nested_worker_script_load(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
) -> Option<crate::context_bootstrap::NestedWorkerScriptLoad> {
    let state = get_worker_state(scope)?;
    state
        .borrow_mut()
        .nested_workers
        .get_mut(&worker_id)?
        .script_load
        .take()
}

pub(crate) fn nested_worker_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker_id: DedicatedWorkerId,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = get_worker_state(scope)?;
    let state = state.borrow();
    let worker = state.nested_workers.get(&worker_id)?;
    Some(v8::Local::new(scope, &worker.wrapper))
}

pub(crate) fn fail_nested_worker_script_load(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let mut state = state.borrow_mut();
    let Some(worker) = state.nested_workers.get_mut(&worker_id) else {
        return;
    };
    if let Some(cancel) = worker.script_load_cancel.take() {
        cancel.cancel();
    }
    let tasks = std::mem::take(&mut worker.pending_tasks);
    let load = worker.script_load.take();
    drop(state);
    drop(tasks);
    drop(load);
}

pub(crate) fn queue_nested_worker_task(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
    task: crate::worker::WorkerMessage,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let mut state = state.borrow_mut();
    let Some(worker) = state.nested_workers.get_mut(&worker_id) else {
        return false;
    };
    if let Some(handle) = worker.handle.as_ref() {
        handle.queue_task(task);
    } else if worker.script_load_cancel.is_some() {
        worker.pending_tasks.push_back(task);
    } else {
        return false;
    }
    true
}

pub(crate) fn terminate_nested_worker(
    scope: &mut v8::PinScope<'_, '_>,
    worker_id: DedicatedWorkerId,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let worker = state.borrow_mut().nested_workers.remove(&worker_id);
    worker.is_some()
}

pub(in crate::worker) fn retire_nested_workers(state: &Rc<RefCell<WorkerGlobalState>>) {
    // Drop native handles after releasing the state borrow. Their existing
    // termination path wakes each child without synchronously joining it.
    let workers = std::mem::take(&mut state.borrow_mut().nested_workers);
    drop(workers);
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
        .nested_workers
        .get(&worker_id)
        .map(|worker| v8::Local::new(scope, &worker.wrapper));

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

pub(crate) fn check_and_queue_nested_worker_constructor_csp(
    scope: &mut v8::PinScope<'_, '_>,
    request_url: &Url,
) -> Result<(), String> {
    let state = get_worker_state(scope)
        .expect("nested Worker construction requires an installed worker global state");
    let (wake_tx, report_only_violation, enforce_violation) = {
        let state = state.borrow();
        let protected_url = state
            .current_script_url
            .as_ref()
            .expect("nested Worker construction requires a current worker script URL");
        (
            state.worker_wake_tx.clone(),
            worker_content_security_policy_report_only_violation(
                &state,
                protected_url,
                request_url,
                crate::content_security_policy::ContentSecurityPolicyResourceKind::WorkerConstructor,
            ),
            worker_content_security_policy_violation(
                &state,
                protected_url,
                request_url,
                crate::content_security_policy::ContentSecurityPolicyResourceKind::WorkerConstructor,
            ),
        )
    };

    if let Some(violation) = report_only_violation {
        let _ = wake_tx.send(WorkerMessage::DispatchContentSecurityPolicyViolation {
            violation: Box::new(violation),
            report: true,
        });
    }
    let Some(violation) = enforce_violation else {
        return Ok(());
    };
    let message = worker_content_security_policy_error_message(&violation, "Worker");
    let _ = wake_tx.send(WorkerMessage::DispatchContentSecurityPolicyViolation {
        violation: Box::new(violation),
        report: true,
    });
    Err(message)
}
