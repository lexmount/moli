use crate::service_worker_request_ids::{
    ServiceWorkerContainerUpdateRequestId, ServiceWorkerRegistrationRequestId,
    ServiceWorkerRegistrationUpdateRequestId, ServiceWorkerUnregisterRequestId,
};

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use moli_storage_key::MoliStorageKey;
use url::Url;

use crate::{
    network::{BrowserResourceRuntimeBinding, ResourceRequestClient},
    page_task_queue::RendererPageServiceWorkerTaskSender,
    runtime::RendererWorkerContextRuntime,
    types::{
        ServiceWorkerRegistrationCompletion, ServiceWorkerRegistrationResult,
        ServiceWorkerUnregisterCompletion,
    },
    worker::{WorkerNetworkPolicy, WorkerScriptKind},
};

use super::{
    errors::ServiceWorkerRegistrationError,
    events::ServiceWorkerRegistrationUpdateResult,
    host::SharedRendererServiceWorkerHost,
    ids::{ServiceWorkerRegistrationId, ServiceWorkerVersionId},
    object_info::ServiceWorkerRegistrationObjectInfo,
    registration::ServiceWorkerUpdateViaCache,
    run_owner::ServiceWorkerRunOwner,
    script_loading::ServiceWorkerScriptUpdateCheckParams,
    snapshots::ServiceWorkerRegistrationSnapshot,
    state::ServiceWorkerDocumentSubscription,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ServiceWorkerRegistrationJobKind {
    Register,
    Update(ServiceWorkerRegistrationId),
}

#[derive(Clone)]
pub(crate) struct ServiceWorkerLaunchParams {
    pub(super) registration_id: ServiceWorkerRegistrationId,
    pub(super) run_owner: ServiceWorkerRunOwner,
    pub(super) script_url: Url,
    pub(super) scope_url: Url,
    pub(super) storage_key: String,
    pub(super) document_url: Url,
    pub(super) script_kind: WorkerScriptKind,
    pub(super) request_client: ResourceRequestClient,
    pub(super) network_policy: WorkerNetworkPolicy,
    pub(super) worker_context_runtime: RendererWorkerContextRuntime,
    pub(super) broadcast_channel_top_level_site: Option<String>,
    pub(super) indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub(super) storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub(super) pause_evaluation_until_debugger: bool,
}

#[derive(Clone)]
pub(crate) enum ServiceWorkerRegisterJob {
    Window {
        request_id: ServiceWorkerRegistrationRequestId,
        document_owner: crate::window_document_identity::WindowDocumentOwner,
        completion_tx: RendererPageServiceWorkerTaskSender,
        subscription: Option<ServiceWorkerDocumentSubscription>,
    },
    Worker {
        request_id: ServiceWorkerRegistrationUpdateRequestId,
        host: SharedRendererServiceWorkerHost,
    },
    WorkerContainer {
        request_id: ServiceWorkerContainerUpdateRequestId,
        completion_tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    },
}

impl std::fmt::Debug for ServiceWorkerRegisterJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Window {
                request_id,
                document_owner,
                ..
            } => f
                .debug_struct("ServiceWorkerRegisterJob::Window")
                .field("request_id", request_id)
                .field("document_owner", document_owner)
                .finish_non_exhaustive(),
            Self::Worker { request_id, host } => f
                .debug_struct("ServiceWorkerRegisterJob::Worker")
                .field("request_id", request_id)
                .field("owner", &host.run_owner())
                .finish_non_exhaustive(),
            Self::WorkerContainer { request_id, .. } => f
                .debug_struct("ServiceWorkerRegisterJob::WorkerContainer")
                .field("request_id", request_id)
                .finish_non_exhaustive(),
        }
    }
}

impl ServiceWorkerRegisterJob {
    pub(super) fn window(
        request_id: ServiceWorkerRegistrationRequestId,
        document_owner: crate::window_document_identity::WindowDocumentOwner,
        completion_tx: RendererPageServiceWorkerTaskSender,
        subscription: Option<ServiceWorkerDocumentSubscription>,
    ) -> Self {
        Self::Window {
            request_id,
            document_owner,
            completion_tx,
            subscription,
        }
    }

    pub(super) fn worker(
        request_id: ServiceWorkerRegistrationUpdateRequestId,
        host: SharedRendererServiceWorkerHost,
    ) -> Self {
        Self::Worker { request_id, host }
    }

    pub(super) fn send(
        self,
        result: std::result::Result<
            ServiceWorkerRegistrationObjectInfo,
            ServiceWorkerRegistrationError,
        >,
    ) {
        match self {
            Self::Window {
                request_id,
                document_owner,
                completion_tx,
                ..
            } => {
                let _ = completion_tx.send_service_worker_registration(
                    ServiceWorkerRegistrationCompletion {
                        request_id,
                        document_owner,
                        result: ServiceWorkerRegistrationResult::Register(result),
                    },
                );
            }
            Self::Worker { request_id, host } => {
                host.dispatch_registration_update_result(ServiceWorkerRegistrationUpdateResult {
                    request_id,
                    result: result.map(|_| ()),
                });
            }
            Self::WorkerContainer {
                request_id,
                completion_tx,
            } => {
                let _ =
                    completion_tx.send(crate::worker::WorkerMessage::ServiceWorkerUpdateResult {
                        request_id,
                        result: Box::new(result.map(|info| (*info.snapshot).clone())),
                    });
            }
        }
    }

    pub(super) fn publish_locked(
        state: &mut super::state::ServiceWorkerRuntimeState,
        jobs: Vec<Self>,
        snapshot: ServiceWorkerRegistrationSnapshot,
    ) {
        let snapshot = Arc::new(snapshot);
        for job in jobs {
            let result = match &job {
                Self::Window {
                    subscription,
                    completion_tx,
                    ..
                } => {
                    let window = subscription.and_then(|subscription| {
                        state.window_for_document_subscription(subscription, completion_tx)
                    });
                    state.export_registration(snapshot.clone(), window.as_ref())
                }
                Self::Worker { request_id, host } => {
                    host.dispatch_registration_update_result(
                        ServiceWorkerRegistrationUpdateResult {
                            request_id: *request_id,
                            result: Ok(()),
                        },
                    );
                    continue;
                }
                Self::WorkerContainer { .. } => state.export_registration(snapshot.clone(), None),
            };
            job.send(Ok(result));
        }
    }

    pub(super) fn send_all(
        jobs: Vec<Self>,
        result: std::result::Result<
            ServiceWorkerRegistrationObjectInfo,
            ServiceWorkerRegistrationError,
        >,
    ) {
        for job in jobs {
            job.send(result.clone());
        }
    }
}

pub(crate) struct ServiceWorkerContainerUpdate {
    pub(crate) registration_id: ServiceWorkerRegistrationId,
    pub(crate) caller_version_id: Option<ServiceWorkerVersionId>,
    pub(crate) storage_key: String,
    pub(crate) document_url: Url,
    pub(crate) request_client: ResourceRequestClient,
    pub(crate) network_policy: WorkerNetworkPolicy,
    pub(crate) worker_context_runtime: RendererWorkerContextRuntime,
    pub(crate) broadcast_channel_top_level_site: Option<String>,
    pub(crate) indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub(crate) storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub(crate) completion: ServiceWorkerRegisterJob,
}

pub(crate) struct ServiceWorkerRegistrationRequest {
    pub(crate) script_url: Url,
    pub(crate) scope_url: Url,
    pub(crate) document_url: Url,
    pub(crate) storage_key: String,
    pub(crate) script_kind: WorkerScriptKind,
    pub(crate) update_via_cache: ServiceWorkerUpdateViaCache,
    pub(crate) request_client: ResourceRequestClient,
    pub(crate) network_policy: WorkerNetworkPolicy,
    pub(crate) worker_context_runtime: RendererWorkerContextRuntime,
    pub(crate) broadcast_channel_top_level_site: Option<String>,
    pub(crate) indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub(crate) storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub(crate) completion: ServiceWorkerRegisterJob,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ServiceWorkerRegisterJobPhase {
    Initial,
    Update,
    Install,
    Complete,
    Abort,
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerPendingRegisterJob {
    kind: ServiceWorkerRegistrationJobKind,
    phase: ServiceWorkerRegisterJobPhase,
    skip_waiting_after_install: bool,
    callbacks: Vec<ServiceWorkerRegisterJob>,
}

impl ServiceWorkerPendingRegisterJob {
    #[cfg(test)]
    pub(super) fn new(callbacks: Vec<ServiceWorkerRegisterJob>) -> Self {
        Self::new_with_options(ServiceWorkerRegistrationJobKind::Register, callbacks, false)
    }

    pub(super) fn new_with_options(
        kind: ServiceWorkerRegistrationJobKind,
        callbacks: Vec<ServiceWorkerRegisterJob>,
        skip_waiting_after_install: bool,
    ) -> Self {
        Self {
            kind,
            phase: ServiceWorkerRegisterJobPhase::Initial,
            skip_waiting_after_install,
            callbacks,
        }
    }

    #[cfg(test)]
    pub(super) fn phase(&self) -> ServiceWorkerRegisterJobPhase {
        self.phase
    }

    pub(super) fn install_started(&self) -> bool {
        matches!(
            self.phase,
            ServiceWorkerRegisterJobPhase::Install | ServiceWorkerRegisterJobPhase::Complete
        )
    }

    pub(super) fn start_update(&mut self) {
        self.phase = ServiceWorkerRegisterJobPhase::Update;
    }

    pub(super) fn skip_waiting_after_install(&self) -> bool {
        self.skip_waiting_after_install
    }

    pub(super) fn accepts_equivalent_job(&self, kind: ServiceWorkerRegistrationJobKind) -> bool {
        self.kind == kind && self.phase == ServiceWorkerRegisterJobPhase::Update
    }

    pub(super) fn add_callbacks(
        &mut self,
        callbacks: Vec<ServiceWorkerRegisterJob>,
        skip_waiting_after_install: bool,
    ) {
        debug_assert_eq!(self.phase, ServiceWorkerRegisterJobPhase::Update);
        self.skip_waiting_after_install |= skip_waiting_after_install;
        self.callbacks.extend(callbacks);
    }

    pub(super) fn complete_install_started(&mut self) -> Vec<ServiceWorkerRegisterJob> {
        self.phase = ServiceWorkerRegisterJobPhase::Install;
        std::mem::take(&mut self.callbacks)
    }

    pub(super) fn complete(&mut self) -> Vec<ServiceWorkerRegisterJob> {
        self.phase = ServiceWorkerRegisterJobPhase::Complete;
        std::mem::take(&mut self.callbacks)
    }

    pub(super) fn abort_before_install(&mut self) -> Vec<ServiceWorkerRegisterJob> {
        self.phase = ServiceWorkerRegisterJobPhase::Abort;
        std::mem::take(&mut self.callbacks)
    }
}

#[derive(Clone, Debug)]
pub(super) enum ServiceWorkerUnregisterJob {
    Page {
        request_id: ServiceWorkerUnregisterRequestId,
        document_owner: crate::window_document_identity::WindowDocumentOwner,
        completion_tx: RendererPageServiceWorkerTaskSender,
    },
    Worker {
        request_id: ServiceWorkerUnregisterRequestId,
        completion_tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    },
}

impl ServiceWorkerUnregisterJob {
    pub(super) fn send(self, result: Result<bool, ServiceWorkerRegistrationError>) {
        match self {
            Self::Page {
                request_id,
                document_owner,
                completion_tx,
            } => {
                let _ = completion_tx.send_service_worker_unregister(
                    ServiceWorkerUnregisterCompletion {
                        request_id,
                        document_owner,
                        result,
                    },
                );
            }
            Self::Worker {
                request_id,
                completion_tx,
            } => {
                let _ = completion_tx.send(
                    crate::worker::WorkerMessage::ServiceWorkerUnregisterResult {
                        request_id,
                        result,
                    },
                );
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ServiceWorkerUnregisterJobPhase {
    Initial,
    MarkPending,
    Resolve,
    Complete,
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerQueuedUnregisterJob {
    phase: ServiceWorkerUnregisterJobPhase,
    callbacks: Vec<ServiceWorkerUnregisterJob>,
}

impl ServiceWorkerQueuedUnregisterJob {
    pub(super) fn new(job: Option<ServiceWorkerUnregisterJob>) -> Self {
        Self {
            phase: ServiceWorkerUnregisterJobPhase::Initial,
            callbacks: job.into_iter().collect(),
        }
    }

    pub(super) fn append_callbacks_from(&mut self, other: Self) {
        debug_assert_eq!(self.phase, ServiceWorkerUnregisterJobPhase::Initial);
        debug_assert_eq!(other.phase, ServiceWorkerUnregisterJobPhase::Initial);
        self.callbacks.extend(other.callbacks);
    }

    pub(super) fn mark_pending(&mut self) {
        debug_assert_eq!(self.phase, ServiceWorkerUnregisterJobPhase::Initial);
        self.phase = ServiceWorkerUnregisterJobPhase::MarkPending;
    }

    #[cfg(test)]
    pub(super) fn phase(&self) -> ServiceWorkerUnregisterJobPhase {
        self.phase
    }

    pub(super) fn send_all(
        mut self,
        result: Result<bool, ServiceWorkerRegistrationError>,
    ) -> ServiceWorkerUnregisterJobPhase {
        debug_assert_eq!(self.phase, ServiceWorkerUnregisterJobPhase::MarkPending);
        self.phase = ServiceWorkerUnregisterJobPhase::Resolve;
        for callback in self.callbacks {
            callback.send(result.clone());
        }
        self.phase = ServiceWorkerUnregisterJobPhase::Complete;
        self.phase
    }
}

#[derive(Clone)]
pub(super) struct ServiceWorkerQueuedRegisterJob {
    pub(super) job_kind: ServiceWorkerRegistrationJobKind,
    pub(super) script_url: Url,
    pub(super) scope_url: Url,
    pub(super) document_url: Url,
    pub(super) storage_key: String,
    pub(super) script_kind: WorkerScriptKind,
    pub(super) update_via_cache: ServiceWorkerUpdateViaCache,
    pub(super) force_bypass_cache: bool,
    pub(super) skip_script_comparison: bool,
    pub(super) skip_waiting_after_install: bool,
    pub(super) force_update_page_load_waiter_ids: Vec<u64>,
    pub(super) request_client: ResourceRequestClient,
    pub(super) network_policy: WorkerNetworkPolicy,
    pub(super) worker_context_runtime: RendererWorkerContextRuntime,
    pub(super) broadcast_channel_top_level_site: Option<String>,
    pub(super) indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub(super) storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub(super) callbacks: Vec<ServiceWorkerRegisterJob>,
}

impl ServiceWorkerQueuedRegisterJob {
    pub(super) fn registration_key(&self) -> ServiceWorkerRegistrationKey {
        ServiceWorkerRegistrationKey::for_scope_and_storage_key(
            &self.scope_url,
            self.storage_key.clone(),
        )
    }

    pub(super) fn matches_registration_job(&self, other: &Self) -> bool {
        self.job_kind == other.job_kind
            && self.scope_url == other.scope_url
            && self.storage_key == other.storage_key
            && self.script_url == other.script_url
            && self.script_kind == other.script_kind
            && self.update_via_cache == other.update_via_cache
            && self.force_bypass_cache == other.force_bypass_cache
            && self.skip_script_comparison == other.skip_script_comparison
            && self.skip_waiting_after_install == other.skip_waiting_after_install
    }

    pub(super) fn append_callbacks_from(&mut self, other: Self) {
        self.callbacks.extend(other.callbacks);
        self.force_update_page_load_waiter_ids
            .extend(other.force_update_page_load_waiter_ids);
    }
}

pub(super) struct ServiceWorkerPendingMainScriptUpdateCheck {
    pub(super) queued_job: ServiceWorkerQueuedRegisterJob,
    pub(super) newest_version_id: ServiceWorkerVersionId,
    pub(super) newest_body_sha256: String,
    pub(super) new_version_id: ServiceWorkerVersionId,
    deferred_load_params: Option<ServiceWorkerScriptUpdateCheckParams>,
}

impl ServiceWorkerPendingMainScriptUpdateCheck {
    pub(super) fn new(
        queued_job: ServiceWorkerQueuedRegisterJob,
        newest_version_id: ServiceWorkerVersionId,
        newest_body_sha256: String,
        new_version_id: ServiceWorkerVersionId,
    ) -> Self {
        Self {
            queued_job,
            newest_version_id,
            newest_body_sha256,
            new_version_id,
            deferred_load_params: None,
        }
    }

    pub(super) fn matches_registration_job(&self, job: &ServiceWorkerQueuedRegisterJob) -> bool {
        self.queued_job.matches_registration_job(job)
    }

    pub(super) fn append_callbacks_from(&mut self, job: ServiceWorkerQueuedRegisterJob) {
        self.queued_job.append_callbacks_from(job);
    }

    pub(super) fn defer_until_debugger(
        &mut self,
        load_params: ServiceWorkerScriptUpdateCheckParams,
    ) {
        self.deferred_load_params = Some(load_params);
    }

    #[cfg(feature = "devtools")]
    pub(super) fn take_deferred_load_params(
        &mut self,
    ) -> Option<ServiceWorkerScriptUpdateCheckParams> {
        self.deferred_load_params.take()
    }

    pub(super) fn abort(self) -> ServiceWorkerAbortedJob {
        ServiceWorkerAbortedJob::Register(self.queued_job.callbacks)
    }
}

pub(super) enum ServiceWorkerMainScriptUpdateCheckStart {
    Start(
        Box<(
            ServiceWorkerRegistrationId,
            ServiceWorkerScriptUpdateCheckParams,
        )>,
    ),
    WaitForDebugger,
}

impl std::fmt::Debug for ServiceWorkerQueuedRegisterJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceWorkerQueuedRegisterJob")
            .field("job_kind", &self.job_kind)
            .field("script_url", &self.script_url)
            .field("scope_url", &self.scope_url)
            .field("document_url", &self.document_url)
            .field("storage_key", &self.storage_key)
            .field("script_kind", &self.script_kind)
            .field("update_via_cache", &self.update_via_cache)
            .field("force_bypass_cache", &self.force_bypass_cache)
            .field("skip_script_comparison", &self.skip_script_comparison)
            .field(
                "skip_waiting_after_install",
                &self.skip_waiting_after_install,
            )
            .field(
                "force_update_page_load_waiter_count",
                &self.force_update_page_load_waiter_ids.len(),
            )
            .field("callback_count", &self.callbacks.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub(super) enum ServiceWorkerQueuedJob {
    Register(Box<ServiceWorkerQueuedRegisterJob>),
    Unregister(ServiceWorkerQueuedUnregisterJob),
}

pub(super) enum ServiceWorkerAbortedJob {
    Register(Vec<ServiceWorkerRegisterJob>),
    Unregister(Vec<ServiceWorkerUnregisterJob>),
}

impl ServiceWorkerQueuedJob {
    fn abort(self) -> ServiceWorkerAbortedJob {
        match self {
            Self::Register(job) => ServiceWorkerAbortedJob::Register(job.callbacks),
            Self::Unregister(job) => ServiceWorkerAbortedJob::Unregister(job.callbacks),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ServiceWorkerRegistrationKey {
    pub(super) scope_url: Url,
    pub(super) storage_key: String,
}

impl ServiceWorkerRegistrationKey {
    #[cfg(any(test, feature = "devtools"))]
    pub(super) fn for_scope_url(scope_url: &Url) -> Self {
        Self {
            scope_url: scope_url.clone(),
            storage_key: Self::storage_key_for_scope_url(scope_url),
        }
    }

    pub(super) fn for_scope_and_storage_key(scope_url: &Url, storage_key: String) -> Self {
        Self {
            scope_url: scope_url.clone(),
            storage_key,
        }
    }

    pub(super) fn storage_key_for_scope_url(scope_url: &Url) -> String {
        Self::first_party_storage_key_for_url(scope_url)
    }

    pub(super) fn first_party_storage_key_for_url(url: &Url) -> String {
        MoliStorageKey::first_party_from_url(url, None).serialized_storage_key()
    }
}

#[derive(Default)]
pub(super) struct ServiceWorkerJobCoordinator {
    queues: HashMap<ServiceWorkerRegistrationKey, VecDeque<ServiceWorkerQueuedJob>>,
    scopes_waiting_for_store: HashSet<ServiceWorkerRegistrationKey>,
}

impl ServiceWorkerJobCoordinator {
    /// One storage request per scope. The scope queue owns the front
    /// register job and any subsequent register/unregister jobs throughout.
    pub(super) fn enqueue_register_waiting_for_store(
        &mut self,
        key: ServiceWorkerRegistrationKey,
        job: ServiceWorkerQueuedRegisterJob,
    ) -> bool {
        let first = self.scopes_waiting_for_store.insert(key.clone());
        self.enqueue_register(key, job);
        first
    }

    pub(super) fn scope_waiting_for_store(&self, key: &ServiceWorkerRegistrationKey) -> bool {
        self.scopes_waiting_for_store.contains(key)
    }

    pub(super) fn finish_scope_lookup(&mut self, key: &ServiceWorkerRegistrationKey) -> bool {
        self.scopes_waiting_for_store.remove(key)
    }

    pub(super) fn enqueue_register(
        &mut self,
        key: ServiceWorkerRegistrationKey,
        job: ServiceWorkerQueuedRegisterJob,
    ) {
        let queue = self.queues.entry(key).or_default();
        if let Some(ServiceWorkerQueuedJob::Register(existing)) = queue.back_mut()
            && existing.matches_registration_job(&job)
        {
            existing.append_callbacks_from(job);
            return;
        }
        queue.push_back(ServiceWorkerQueuedJob::Register(Box::new(job)));
    }

    pub(super) fn enqueue_unregister(
        &mut self,
        key: ServiceWorkerRegistrationKey,
        job: Option<ServiceWorkerUnregisterJob>,
    ) {
        let queue = self.queues.entry(key).or_default();
        let job = ServiceWorkerQueuedUnregisterJob::new(job);
        if let Some(ServiceWorkerQueuedJob::Unregister(existing)) = queue.back_mut() {
            existing.append_callbacks_from(job);
            return;
        }
        queue.push_back(ServiceWorkerQueuedJob::Unregister(job));
    }

    pub(super) fn pop_next(
        &mut self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Option<ServiceWorkerQueuedJob> {
        let queue = self.queues.get_mut(key)?;
        let job = queue.pop_front();
        if queue.is_empty() {
            self.queues.remove(key);
        }
        job
    }

    pub(super) fn abort_matching(
        &mut self,
        matches: impl Fn(&ServiceWorkerRegistrationKey) -> bool,
    ) -> Vec<ServiceWorkerAbortedJob> {
        self.scopes_waiting_for_store.retain(|key| !matches(key));
        self.queues
            .extract_if(|key, _| matches(key))
            .flat_map(|(_, queue)| queue.into_iter().map(ServiceWorkerQueuedJob::abort))
            .collect()
    }

    pub(super) fn has_jobs(&self, key: &ServiceWorkerRegistrationKey) -> bool {
        self.queues.get(key).is_some_and(|queue| !queue.is_empty())
    }

    pub(super) fn has_queued_unregistration(&self, key: &ServiceWorkerRegistrationKey) -> bool {
        self.queues.get(key).is_some_and(|queue| {
            queue
                .iter()
                .any(|job| matches!(job, ServiceWorkerQueuedJob::Unregister(_)))
        })
    }

    pub(super) fn queued_register_job_count(&self, key: &ServiceWorkerRegistrationKey) -> usize {
        self.queues
            .get(key)
            .map(|queue| {
                queue
                    .iter()
                    .filter(|job| matches!(job, ServiceWorkerQueuedJob::Register(_)))
                    .count()
            })
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(super) fn queued_register_job_options(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Vec<(bool, bool, bool)> {
        self.queues
            .get(key)
            .map(|queue| {
                queue
                    .iter()
                    .filter_map(|job| match job {
                        ServiceWorkerQueuedJob::Register(job) => Some((
                            job.force_bypass_cache,
                            job.skip_script_comparison,
                            job.skip_waiting_after_install,
                        )),
                        ServiceWorkerQueuedJob::Unregister(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn queued_unregistration_job_count(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> usize {
        self.queues
            .get(key)
            .map(|queue| {
                queue
                    .iter()
                    .filter(|job| matches!(job, ServiceWorkerQueuedJob::Unregister(_)))
                    .count()
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn queued_unregistration_phases(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Vec<ServiceWorkerUnregisterJobPhase> {
        self.queues
            .get(key)
            .map(|queue| {
                queue
                    .iter()
                    .filter_map(|job| match job {
                        ServiceWorkerQueuedJob::Register(_) => None,
                        ServiceWorkerQueuedJob::Unregister(job) => Some(job.phase),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ServiceWorkerUnregisterStart {
    Completed(Result<bool, ServiceWorkerRegistrationError>),
    Queued,
}

impl ServiceWorkerUnregisterStart {
    pub(super) fn complete(
        job: Option<ServiceWorkerUnregisterJob>,
        result: Result<bool, ServiceWorkerRegistrationError>,
    ) -> Self {
        if let Some(job) = job {
            job.send(result);
            Self::Queued
        } else {
            Self::Completed(result)
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerVersionLaunchConfig {
    pub(super) document_url: Url,
    request_client: ServiceWorkerRequestClientSource,
    pub(super) network_policy: WorkerNetworkPolicy,
    pub(super) worker_context_runtime: RendererWorkerContextRuntime,
    pub(super) broadcast_channel_top_level_site: Option<String>,
    pub(super) indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub(super) storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
}

#[derive(Clone, Debug)]
enum ServiceWorkerRequestClientSource {
    /// A registration/update job captures the exact browser runtime and
    /// request policy that created this version.
    Captured(ResourceRequestClient),
    /// Persisted registrations have no serializable network object. Resolve
    /// their client from the browser-context authority at launch time instead
    /// of waiting for an ambient page fetch to patch the version.
    Restored(BrowserResourceRuntimeBinding),
}

impl ServiceWorkerRequestClientSource {
    fn materialize(&self) -> ResourceRequestClient {
        match self {
            Self::Captured(client) => client.clone(),
            Self::Restored(binding) => {
                ResourceRequestClient::from_browser_resource_runtime(binding.current())
            }
        }
    }
}

impl ServiceWorkerVersionLaunchConfig {
    pub(super) fn request_client(&self) -> ResourceRequestClient {
        self.request_client.materialize()
    }

    pub(super) fn from_queued_register_job(job: &ServiceWorkerQueuedRegisterJob) -> Self {
        Self {
            document_url: job.document_url.clone(),
            request_client: ServiceWorkerRequestClientSource::Captured(job.request_client.clone()),
            network_policy: job.network_policy.clone(),
            worker_context_runtime: job.worker_context_runtime.clone(),
            broadcast_channel_top_level_site: job.broadcast_channel_top_level_site.clone(),
            indexed_db_manager: job.indexed_db_manager.clone(),
            storage_bucket_store: job.storage_bucket_store.clone(),
        }
    }

    pub(super) fn restored(
        document_url: Url,
        worker_context_runtime: RendererWorkerContextRuntime,
        browser_resource_runtime: BrowserResourceRuntimeBinding,
    ) -> Self {
        let (indexed_db_manager, storage_bucket_store) = worker_context_runtime
            .restored_service_worker_storage
            .as_ref()
            .map_or((None, None), |storage| {
                (
                    Some(storage.indexed_db_manager.clone()),
                    Some(storage.storage_bucket_store.clone()),
                )
            });
        Self {
            document_url,
            request_client: ServiceWorkerRequestClientSource::Restored(browser_resource_runtime),
            network_policy: WorkerNetworkPolicy::default(),
            worker_context_runtime,
            broadcast_channel_top_level_site: None,
            indexed_db_manager,
            storage_bucket_store,
        }
    }

    pub(super) fn to_launch_params(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        run_owner: &ServiceWorkerRunOwner,
        script_url: Url,
        scope_url: Url,
        storage_key: String,
        script_kind: WorkerScriptKind,
    ) -> ServiceWorkerLaunchParams {
        ServiceWorkerLaunchParams {
            registration_id,
            run_owner: run_owner.clone(),
            script_url,
            scope_url,
            storage_key,
            document_url: self.document_url.clone(),
            script_kind,
            request_client: self.request_client.materialize(),
            network_policy: self.network_policy.clone(),
            worker_context_runtime: self.worker_context_runtime.clone(),
            broadcast_channel_top_level_site: self.broadcast_channel_top_level_site.clone(),
            indexed_db_manager: self.indexed_db_manager.clone(),
            storage_bucket_store: self.storage_bucket_store.clone(),
            pause_evaluation_until_debugger: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_worker_request_ids::request_id_for_test;

    #[test]
    fn pending_register_job_resolves_when_install_starts() {
        let queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut job = ServiceWorkerPendingRegisterJob::new(vec![ServiceWorkerRegisterJob::window(
            request_id_for_test(1),
            crate::window_document_identity::WindowDocumentOwner::for_test(1),
            queue.sender(),
            None,
        )]);

        job.start_update();
        assert_eq!(job.phase(), ServiceWorkerRegisterJobPhase::Update);
        assert!(job.accepts_equivalent_job(ServiceWorkerRegistrationJobKind::Register));
        let callbacks = job.complete_install_started();
        assert_eq!(callbacks.len(), 1);
        assert_eq!(job.phase(), ServiceWorkerRegisterJobPhase::Install);
        assert!(!job.accepts_equivalent_job(ServiceWorkerRegistrationJobKind::Register));

        let callbacks = job.complete();
        assert!(callbacks.is_empty());
        assert_eq!(job.phase(), ServiceWorkerRegisterJobPhase::Complete);
    }

    #[test]
    fn pending_register_job_abort_before_install_sets_abort_phase() {
        let mut job = ServiceWorkerPendingRegisterJob::new(Vec::new());

        job.start_update();
        assert!(job.abort_before_install().is_empty());

        assert_eq!(job.phase(), ServiceWorkerRegisterJobPhase::Abort);
    }
}
