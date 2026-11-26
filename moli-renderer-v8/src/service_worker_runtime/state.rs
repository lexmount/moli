use crate::service_worker_request_ids::ServiceWorkerReadyRequestId;

#[cfg(feature = "devtools")]
use std::sync::atomic::AtomicBool;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak, atomic::AtomicU64},
};

use parking_lot::Mutex;
use url::Url;

use crate::{
    network::ResourceRequestClient,
    page_task_queue::{RendererPageServiceWorkerTaskSender, RendererResourceCompletionSender},
    runtime::{
        RendererRuntimeInspectorMessage, RendererServiceWorkerConsoleMessage,
        RendererServiceWorkerExceptionMessage, RendererServiceWorkerFetchDiagnostic,
        RendererServiceWorkerRunIdentity, RendererServiceWorkerTargetEvent,
        RendererServiceWorkerTargetInfo, RendererServiceWorkerVersionStatus,
        RendererWorkerContextRuntime,
    },
    types::{
        AsyncSubresourceNetworkContext, ServiceWorkerClientMessagePublication,
        ServiceWorkerControllerChangeCompletion, ServiceWorkerReadyCompletion,
        ServiceWorkerWindowClientTarget, ServiceWorkerWindowSubscription,
    },
    window_document_identity::WindowDocumentOwner,
    worker::WorkerMessage,
    worker_owner_wake::WorkerOwnerWakeRoutes,
};

use super::{
    clients::{
        ServiceWorkerClientFrameType, ServiceWorkerClientQuery, ServiceWorkerClientType,
        ServiceWorkerClientVisibilityState,
    },
    diagnostics::ServiceWorkerMainScriptUpdateCheckDiagnostics,
    events::{
        ServiceWorkerFetchCompletion, ServiceWorkerFetchEvent, ServiceWorkerFetchRequestMetadata,
        ServiceWorkerLifecycleEvent, ServiceWorkerMessageEvent, ServiceWorkerNotificationEvent,
        ServiceWorkerPeriodicSyncEvent, ServiceWorkerPushEvent,
        ServiceWorkerPushSubscriptionSnapshot, ServiceWorkerRequestDestination,
        ServiceWorkerSyncEvent,
    },
    functional_events::{
        ServiceWorkerNotificationRecord, ServiceWorkerPeriodicSyncRegistrationRecord,
        ServiceWorkerSyncRegistrationRecord,
    },
    host::SharedRendererServiceWorkerHost,
    ids::{
        ServiceWorkerClientId, ServiceWorkerEventId, ServiceWorkerRegistrationId,
        ServiceWorkerVersionId,
    },
    jobs::{
        ServiceWorkerJobCoordinator, ServiceWorkerLaunchParams,
        ServiceWorkerPendingMainScriptUpdateCheck,
    },
    object_info::{ServiceWorkerObjectInfo, ServiceWorkerObjectObservation},
    owner_wake::ServiceWorkerRuntimeOwnerWake,
    registration::ServiceWorkerRegistration,
    resource_store::ServiceWorkerResourceStore,
    run_owner::ServiceWorkerRunOwner,
    script_loading::{LoadedServiceWorkerScript, ServiceWorkerScriptUpdateCheckParams},
    service_lane::ServiceWorkerServiceLane,
    snapshots::ServiceWorkerRegistrationSnapshot,
    target_output_streams::ServiceWorkerTargetOutputStreams,
    version::{
        ServiceWorkerIdleTimeout, ServiceWorkerPendingStartEvent, ServiceWorkerVersion,
        ServiceWorkerVersionLifecycleState, ServiceWorkerVersionRunningState,
    },
};

#[derive(Clone, Debug, Default)]
pub(super) struct WeakServiceWorkerRuntimeService {
    pub(super) inner: Weak<ServiceWorkerRuntimeInner>,
}

#[cfg(feature = "devtools")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ServiceWorkerDevToolsRelatedPauseOnStartPolicy {
    pub(super) registration_id: ServiceWorkerRegistrationId,
    pub(super) base_version_id: ServiceWorkerVersionId,
    pub(super) script_url: Url,
    pub(super) scope_url: Url,
}

#[cfg(feature = "devtools")]
impl ServiceWorkerDevToolsRelatedPauseOnStartPolicy {
    pub(super) fn matches(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        script_url: &Url,
        scope_url: &Url,
    ) -> bool {
        self.registration_id == registration_id
            && version_id.as_u64() > self.base_version_id.as_u64()
            && self.script_url == *script_url
            && self.scope_url == *scope_url
    }
}

fn target_status_for_lifecycle_state(
    state: ServiceWorkerVersionLifecycleState,
) -> RendererServiceWorkerVersionStatus {
    match state {
        ServiceWorkerVersionLifecycleState::Installing => {
            RendererServiceWorkerVersionStatus::Installing
        }
        ServiceWorkerVersionLifecycleState::Installed => {
            RendererServiceWorkerVersionStatus::Installed
        }
        ServiceWorkerVersionLifecycleState::Activating => {
            RendererServiceWorkerVersionStatus::Activating
        }
        ServiceWorkerVersionLifecycleState::Activated => {
            RendererServiceWorkerVersionStatus::Activated
        }
        ServiceWorkerVersionLifecycleState::Redundant => {
            RendererServiceWorkerVersionStatus::Redundant
        }
    }
}

#[cfg(feature = "devtools")]
pub(super) struct ServiceWorkerDevToolsOptions {
    pub(super) next_force_update_page_load_waiter_id: AtomicU64,
    pub(super) force_update_on_page_load: AtomicBool,
    pub(super) pause_new_workers_on_start_for_devtools: AtomicBool,
}

#[cfg(feature = "devtools")]
impl Default for ServiceWorkerDevToolsOptions {
    fn default() -> Self {
        Self {
            next_force_update_page_load_waiter_id: AtomicU64::new(1),
            force_update_on_page_load: AtomicBool::new(false),
            pause_new_workers_on_start_for_devtools: AtomicBool::new(false),
        }
    }
}

pub(super) struct ServiceWorkerRuntimeInner {
    pub(super) router_races:
        Mutex<HashMap<ServiceWorkerEventId, super::static_router::race::RouterRaceEntry>>,
    pub(super) next_registration_id: AtomicU64,
    pub(super) client_id_allocator: super::ids::ServiceWorkerClientIdAllocator,
    pub(super) next_event_id: AtomicU64,
    #[cfg(feature = "devtools")]
    pub(super) devtools: ServiceWorkerDevToolsOptions,
    pub(super) next_notification_id: AtomicU64,
    pub(super) idle_delay_ms: AtomicU64,
    pub(super) state: Mutex<ServiceWorkerRuntimeState>,
    pub(super) service_lane: ServiceWorkerServiceLane,
    pub(super) owner_wake: Mutex<WorkerOwnerWakeRoutes<ServiceWorkerRuntimeOwnerWake>>,
    pub(super) resource_store: ServiceWorkerResourceStore,
    pub(super) restored_worker_context_runtime: RendererWorkerContextRuntime,
    pub(super) browser_resource_runtime: crate::network::BrowserResourceRuntimeBinding,
    pub(super) storage_bucket_store:
        Mutex<Option<crate::context_bootstrap::SharedStorageBucketStore>>,
    #[cfg(test)]
    pub(super) registration_work_for_test:
        std::sync::OnceLock<std::sync::mpsc::Sender<LifecycleProgress>>,
    #[cfg(test)]
    pub(super) target_output_test_rx:
        Mutex<Option<crate::runtime::RendererOutputTransportReceiver>>,
}

impl ServiceWorkerRuntimeInner {
    pub(super) fn new(
        default_idle_delay_ms: u64,
        resource_store: ServiceWorkerResourceStore,
        restored_worker_context_runtime: RendererWorkerContextRuntime,
        browser_resource_runtime: crate::network::BrowserResourceRuntimeBinding,
        client_id_allocator: super::ids::ServiceWorkerClientIdAllocator,
        browser_context_runtime_id: crate::runtime::RendererBrowserContextRuntimeId,
        output_transport: crate::runtime::RendererOutputTransportSenderSlot,
    ) -> Self {
        Self {
            next_registration_id: AtomicU64::new(1),
            router_races: Mutex::default(),
            client_id_allocator,
            next_event_id: AtomicU64::new(1),
            #[cfg(feature = "devtools")]
            devtools: ServiceWorkerDevToolsOptions::default(),
            next_notification_id: AtomicU64::new(1),
            idle_delay_ms: AtomicU64::new(default_idle_delay_ms),
            state: Mutex::new(ServiceWorkerRuntimeState::new(
                browser_context_runtime_id,
                output_transport,
            )),
            service_lane: ServiceWorkerServiceLane::default(),
            owner_wake: Mutex::default(),
            resource_store,
            restored_worker_context_runtime,
            browser_resource_runtime,
            storage_bucket_store: Mutex::new(None),
            #[cfg(test)]
            registration_work_for_test: Default::default(),
            #[cfg(test)]
            target_output_test_rx: Mutex::new(None),
        }
    }
}

#[derive(Default)]
struct VersionPageLoadWaiters {
    force_update_ids: Vec<u64>,
    activation: Option<tokio::sync::watch::Sender<()>>,
}

pub(super) struct ServiceWorkerRuntimeState {
    pub(super) registrations: HashMap<ServiceWorkerRegistrationId, ServiceWorkerRegistration>,
    pub(super) versions: HashMap<ServiceWorkerVersionId, ServiceWorkerVersion>,
    // A registration removed while an asynchronous read is in flight must
    // not be re-created from that read's stale rows.
    pub(super) registration_removals: u64,
    pub(super) pending_ready_jobs: Vec<ServiceWorkerReadyJob>,
    pub(super) pending_fetch_jobs: HashMap<ServiceWorkerEventId, ServiceWorkerFetchJob>,
    pub(super) pending_fetch_body_uploads: HashMap<ServiceWorkerEventId, ServiceWorkerRunOwner>,
    pub(super) pending_fetch_wait_until: HashMap<ServiceWorkerEventId, ServiceWorkerFetchWaitUntil>,
    pub(super) lifecycle_subscriptions:
        HashMap<ServiceWorkerRegistrationId, Vec<ServiceWorkerRegistrationSubscription>>,
    pub(super) worker_lifecycle_watchers:
        HashMap<ServiceWorkerVersionId, ServiceWorkerWorkerLifecycleWatcher>,
    pub(super) worker_client_lifecycle_watchers: Vec<ServiceWorkerWorkerClientLifecycleWatcher>,
    pub(super) live_clients: HashMap<ServiceWorkerClientId, ServiceWorkerClient>,
    pub(super) pending_client_gets:
        HashMap<ServiceWorkerClientId, Vec<PendingServiceWorkerClientGet>>,
    pub(super) notification_records: Vec<ServiceWorkerNotificationRecord>,
    pub(super) sync_registrations:
        HashMap<(ServiceWorkerRegistrationId, String), ServiceWorkerSyncRegistrationRecord>,
    pub(super) periodic_sync_registrations:
        HashMap<(ServiceWorkerRegistrationId, String), ServiceWorkerPeriodicSyncRegistrationRecord>,
    pub(super) push_subscriptions:
        HashMap<ServiceWorkerRegistrationId, ServiceWorkerPushSubscriptionSnapshot>,
    pub(super) job_coordinator: ServiceWorkerJobCoordinator,
    pub(super) pending_main_script_update_checks:
        HashMap<ServiceWorkerRegistrationId, ServiceWorkerPendingMainScriptUpdateCheck>,
    pub(super) pending_force_update_page_load_waiters:
        HashMap<u64, tokio::sync::oneshot::Sender<()>>,
    version_page_load_waiters: HashMap<ServiceWorkerVersionId, VersionPageLoadWaiters>,
    pub(super) pending_devtools_launches:
        HashMap<ServiceWorkerVersionId, ServiceWorkerQueuedLaunch>,
    pub(super) pending_devtools_evaluation_releases: HashSet<ServiceWorkerVersionId>,
    pub(super) devtools_attached_versions: HashSet<ServiceWorkerVersionId>,
    pub(super) main_script_update_check_diagnostics:
        HashMap<ServiceWorkerRegistrationId, ServiceWorkerMainScriptUpdateCheckDiagnostics>,
    pub(super) service_worker_target_infos:
        HashMap<ServiceWorkerVersionId, RendererServiceWorkerTargetInfo>,
    service_worker_target_run_projections:
        HashMap<ServiceWorkerVersionId, RendererServiceWorkerTargetRunResidence>,
    target_output_streams: ServiceWorkerTargetOutputStreams,
    #[cfg(feature = "devtools")]
    pub(super) devtools_related_pause_on_start_policies:
        Vec<ServiceWorkerDevToolsRelatedPauseOnStartPolicy>,
}

pub(super) struct ServiceWorkerFetchWaitUntil {
    pub(super) owner: ServiceWorkerRunOwner,
    pub(super) navigation_preload_cancel_handle: Option<moli_fetch::FetchCancelHandle>,
}

impl ServiceWorkerFetchWaitUntil {
    pub(super) fn cancel_pending_navigation_preload(&mut self) {
        if let Some(cancel_handle) = self.navigation_preload_cancel_handle.take() {
            cancel_handle.cancel();
        }
    }
}

pub(super) struct PendingServiceWorkerClientGet {
    pub(super) query: ServiceWorkerClientQuery,
    pub(super) owner: ServiceWorkerRunOwner,
}

/// Renderer-owned protocol identity residence for one stable ServiceWorker
/// version target.
///
/// This is a projection journal, not a second run authority. The concrete
/// worker host creates the identity when its V8 run is created; this residence
/// only remembers which exact identity has been exposed to protocol and which
/// one has already reached its terminal.
#[derive(Debug, Default)]
struct RendererServiceWorkerTargetRunResidence {
    last_retired: Option<RendererServiceWorkerRunIdentity>,
    live: Option<RendererServiceWorkerRunIdentity>,
}

impl RendererServiceWorkerTargetRunResidence {
    /// Returns the exact current run or establishes the next renderer-owned
    /// run projection.
    ///
    /// Run-specific output can precede the public `Started` event, so the
    /// first such fact is allowed to establish the projection. A different
    /// exact identity may not replace a live run; the renderer must publish
    /// and retire the old run first.
    fn observe_run(
        &mut self,
        run: RendererServiceWorkerRunIdentity,
    ) -> Option<RendererServiceWorkerRunIdentity> {
        if self.last_retired.as_ref() == Some(&run) {
            return None;
        }
        if let Some(live) = &self.live {
            assert!(
                live == &run,
                "a different ServiceWorker host must not replace a live renderer run"
            );
            return Some(live.clone());
        }

        self.live = Some(run.clone());
        Some(run)
    }

    fn retire_run(
        &mut self,
        run: RendererServiceWorkerRunIdentity,
    ) -> Option<RendererServiceWorkerRunIdentity> {
        let identity = self.observe_run(run)?;
        let live = self
            .live
            .take()
            .expect("an observed ServiceWorker run must remain resident until retirement");
        assert_eq!(
            live, identity,
            "ServiceWorker retirement must consume the exact renderer run"
        );
        self.last_retired = Some(identity.clone());
        Some(identity)
    }

    fn active_run(&self) -> Option<RendererServiceWorkerRunIdentity> {
        self.live.clone()
    }
}

impl ServiceWorkerRuntimeState {
    fn new(
        browser_context_runtime_id: crate::runtime::RendererBrowserContextRuntimeId,
        output_transport: crate::runtime::RendererOutputTransportSenderSlot,
    ) -> Self {
        Self {
            registrations: HashMap::new(),
            versions: HashMap::new(),
            registration_removals: 0,
            pending_ready_jobs: Vec::new(),
            pending_fetch_jobs: HashMap::new(),
            pending_fetch_body_uploads: HashMap::new(),
            pending_fetch_wait_until: HashMap::new(),
            lifecycle_subscriptions: HashMap::new(),
            worker_lifecycle_watchers: HashMap::new(),
            worker_client_lifecycle_watchers: Vec::new(),
            live_clients: HashMap::new(),
            pending_client_gets: HashMap::new(),
            notification_records: Vec::new(),
            sync_registrations: HashMap::new(),
            periodic_sync_registrations: HashMap::new(),
            push_subscriptions: HashMap::new(),
            job_coordinator: ServiceWorkerJobCoordinator::default(),
            pending_main_script_update_checks: HashMap::new(),
            pending_force_update_page_load_waiters: HashMap::new(),
            version_page_load_waiters: HashMap::new(),
            pending_devtools_launches: HashMap::new(),
            pending_devtools_evaluation_releases: HashSet::new(),
            devtools_attached_versions: HashSet::new(),
            main_script_update_check_diagnostics: HashMap::new(),
            service_worker_target_infos: HashMap::new(),
            service_worker_target_run_projections: HashMap::new(),
            target_output_streams: ServiceWorkerTargetOutputStreams::new(
                browser_context_runtime_id,
                output_transport,
            ),
            #[cfg(feature = "devtools")]
            devtools_related_pause_on_start_policies: Vec::new(),
        }
    }

    #[cfg(test)]
    fn new_with_target_output_for_test() -> (Self, crate::runtime::RendererOutputTransportReceiver)
    {
        let (sender, receiver) = crate::runtime::renderer_output_transport_channel();
        let output_transport = crate::runtime::RendererOutputTransportSenderSlot::default();
        output_transport.set(sender);
        (
            Self::new(
                crate::runtime::RendererBrowserContextRuntimeId::new_for_testing(0),
                output_transport,
            ),
            receiver,
        )
    }

    pub(super) fn bind_target_output_transport(
        &self,
        transport: crate::runtime::RendererOutputTransportSender,
    ) {
        self.target_output_streams.bind_transport(transport);
    }

    fn live_target_run(
        &self,
        version_id: ServiceWorkerVersionId,
    ) -> Option<RendererServiceWorkerRunIdentity> {
        let version = self.versions.get(&version_id)?;
        let host = match &version.running_state {
            ServiceWorkerVersionRunningState::Starting { host }
            | ServiceWorkerVersionRunningState::Running { host } => host,
            ServiceWorkerVersionRunningState::Stopped => return None,
        };
        (host.version_id() == version_id && host.run_identity() == version.run)
            .then(|| host.run_identity())
    }

    pub(super) fn observes_live_target_run(
        &self,
        version_id: ServiceWorkerVersionId,
        run: &RendererServiceWorkerRunIdentity,
    ) -> bool {
        self.live_target_run(version_id).as_ref() == Some(run)
    }

    #[cfg(feature = "devtools")]
    pub(super) fn target_output_journal(
        &self,
        version_id: ServiceWorkerVersionId,
    ) -> Option<crate::runtime::RendererTurnOutputJournal> {
        self.target_output_streams.journal(version_id)
    }

    pub(super) fn record_target_created(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        script_url: Url,
        scope_url: Url,
    ) {
        if self.service_worker_target_infos.contains_key(&version_id) {
            return;
        }
        let status = self.target_status_for_version(version_id);
        let active_run = self.live_target_run(version_id);
        let first_party = self
            .registrations
            .get(&registration_id)
            .and_then(|registration| {
                moli_storage_key::deserialize_serialized_storage_key(&registration.storage_key)
            })
            .is_some_and(|key| {
                key == moli_storage_key::MoliStorageKey::first_party_from_url(&scope_url, None)
            });
        let info = RendererServiceWorkerTargetInfo {
            first_party,
            interception_policy: self.versions.get(&version_id).map(|version| {
                crate::network::ResourceInterceptionPolicy(
                    version
                        .launch_config
                        .request_client()
                        .page_network_policy()
                        .isolated_copy(),
                )
            }),
            registration_id: registration_id.as_u64(),
            version_id: version_id.as_u64(),
            script_url: script_url.to_string(),
            scope_url: scope_url.to_string(),
            status,
            network_events: Default::default(),
        };
        self.service_worker_target_infos
            .insert(version_id, info.clone());
        let mut projection = RendererServiceWorkerTargetRunResidence::default();
        if let Some(active_run) = &active_run {
            projection
                .observe_run(active_run.clone())
                .expect("a new target may project its exact live worker host");
        }
        let previous = self
            .service_worker_target_run_projections
            .insert(version_id, projection);
        assert!(
            previous.is_none(),
            "a newly created ServiceWorker target must own one run residence"
        );
        self.target_output_streams.publish_created(
            version_id,
            RendererServiceWorkerTargetEvent::Created { info, active_run },
        );
    }

    pub(super) fn record_target_started(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
    ) -> bool {
        if !self.service_worker_target_infos.contains_key(&version_id) {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.observe_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::Started {
                version_id: version_id.as_u64(),
                run,
            },
        );
        true
    }

    pub(super) fn record_target_stopped(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        reason: impl Into<String>,
    ) -> bool {
        self.discard_pending_run_work(version_id, Some(&run));
        if !self.service_worker_target_infos.contains_key(&version_id) {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.retire_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::Stopped {
                version_id: version_id.as_u64(),
                run,
                reason: reason.into(),
            },
        );
        true
    }

    pub(super) fn remove_version_and_release_waiters(
        &mut self,
        version_id: ServiceWorkerVersionId,
        progress: &mut Vec<LifecycleProgress>,
    ) {
        progress.push(LifecycleProgress::ForceUpdatePageLoadCompleted(
            self.take_page_load_waiters_for_version(version_id),
        ));
        if let Some(host) = self.remove_version(version_id) {
            progress.push(LifecycleProgress::TerminateHost(host));
        }
    }

    pub(super) fn remove_version(
        &mut self,
        version_id: ServiceWorkerVersionId,
    ) -> Option<SharedRendererServiceWorkerHost> {
        self.record_target_destroyed(version_id);
        self.versions.remove(&version_id)?.running_state.into_host()
    }

    pub(super) fn record_target_destroyed(&mut self, version_id: ServiceWorkerVersionId) -> bool {
        self.pending_devtools_launches.remove(&version_id);
        self.pending_devtools_evaluation_releases
            .remove(&version_id);
        self.discard_pending_run_work(version_id, None);
        self.devtools_attached_versions.remove(&version_id);
        if self
            .service_worker_target_infos
            .remove(&version_id)
            .is_none()
        {
            return false;
        }
        let active_run = self
            .service_worker_target_run_projections
            .remove(&version_id)
            .expect("a ServiceWorker target must retain its renderer run residence")
            .active_run();
        self.target_output_streams.publish_destroyed(
            version_id,
            RendererServiceWorkerTargetEvent::Destroyed {
                version_id: version_id.as_u64(),
                active_run,
            },
        );
        true
    }

    fn discard_pending_run_work(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: Option<&RendererServiceWorkerRunIdentity>,
    ) {
        let belongs_to_run = |owner: &ServiceWorkerRunOwner| {
            owner.version_id() == version_id && run.is_none_or(|run| owner.run_identity() == run)
        };
        self.pending_client_gets.retain(|_, gets| {
            gets.retain(|get| !belongs_to_run(&get.owner));
            !gets.is_empty()
        });
        let mut pending_count = 0;
        self.pending_fetch_wait_until.retain(|_, wait_until| {
            if belongs_to_run(&wait_until.owner) {
                pending_count += 1;
                wait_until.cancel_pending_navigation_preload();
                false
            } else {
                true
            }
        });
        if let Some(version) = self.versions.get_mut(&version_id)
            && run.is_none_or(|run| &version.run == run)
        {
            version.in_flight_event_count =
                version.in_flight_event_count.saturating_sub(pending_count);
        }
    }

    pub(super) fn mark_client_execution_ready(
        &mut self,
        client_id: ServiceWorkerClientId,
    ) -> Vec<PendingServiceWorkerClientGet> {
        if let Some(client) = self.live_clients.get_mut(&client_id) {
            client.execution_ready = true;
        }
        self.pending_client_gets
            .remove(&client_id)
            .unwrap_or_default()
    }

    pub(super) fn record_target_version_updated(
        &mut self,
        version_id: ServiceWorkerVersionId,
    ) -> bool {
        let status = self.target_status_for_version(version_id);
        let Some(info) = self.service_worker_target_infos.get_mut(&version_id) else {
            return false;
        };
        info.status = status;
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::VersionUpdated {
                version_id: version_id.as_u64(),
                status,
            },
        );
        true
    }

    fn target_status_for_version(
        &self,
        version_id: ServiceWorkerVersionId,
    ) -> RendererServiceWorkerVersionStatus {
        self.versions
            .get(&version_id)
            .map(|version| target_status_for_lifecycle_state(version.lifecycle_state))
            .unwrap_or(RendererServiceWorkerVersionStatus::New)
    }

    pub(super) fn record_target_console_message(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        message: RendererServiceWorkerConsoleMessage,
    ) -> bool {
        if !self.service_worker_target_infos.contains_key(&version_id) {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.observe_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::Console {
                version_id: version_id.as_u64(),
                run,
                message,
            },
        );
        true
    }

    pub(super) fn record_target_exception_message(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        message: RendererServiceWorkerExceptionMessage,
    ) -> bool {
        if !self.service_worker_target_infos.contains_key(&version_id) {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.observe_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::Exception {
                version_id: version_id.as_u64(),
                run,
                message,
            },
        );
        true
    }

    #[cfg(feature = "devtools")]
    pub(super) fn record_target_resource(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        event: crate::network::ResourceInterceptionEvent,
    ) -> bool {
        // A request can complete after the version has started a different
        // run. Serialize the live-run check and publication with stop/restart.
        if !self.observes_live_target_run(version_id, &run) {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.observe_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::Resource {
                version_id: version_id.as_u64(),
                run,
                event,
            },
        );
        true
    }

    // Sample demand while taking the job. The caller copies request and response
    // data outside the runtime lock only when a Network listener needs it.
    pub(super) fn target_network_enabled(&self, version_id: ServiceWorkerVersionId) -> bool {
        self.service_worker_target_infos
            .get(&version_id)
            .is_some_and(|target| target.network_events.enabled())
    }

    pub(super) fn record_target_fetch_diagnostic(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        diagnostic: RendererServiceWorkerFetchDiagnostic,
    ) -> bool {
        if !self.target_network_enabled(version_id)
            || !self.observes_live_target_run(version_id, &run)
        {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.observe_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::FetchDiagnostic {
                version_id: version_id.as_u64(),
                run,
                diagnostic,
            },
        );
        true
    }

    pub(super) fn record_target_runtime_inspector_messages(
        &mut self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        inspector_session_id: Option<String>,
        messages: Vec<RendererRuntimeInspectorMessage>,
    ) -> bool {
        if !self.service_worker_target_infos.contains_key(&version_id) {
            return false;
        }
        if messages.is_empty() {
            return false;
        }
        let Some(run) = self
            .service_worker_target_run_projections
            .get_mut(&version_id)
            .and_then(|residence| residence.observe_run(run))
        else {
            return false;
        };
        self.target_output_streams.publish(
            version_id,
            RendererServiceWorkerTargetEvent::RuntimeInspectorMessages {
                version_id: version_id.as_u64(),
                run,
                inspector_session_id,
                messages,
            },
        );
        true
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(super) fn insert_force_update_page_load_waiter(
        &mut self,
        waiter_id: u64,
        sender: tokio::sync::oneshot::Sender<()>,
    ) {
        self.pending_force_update_page_load_waiters
            .insert(waiter_id, sender);
    }

    pub(super) fn bind_force_update_page_load_waiters(
        &mut self,
        version_id: ServiceWorkerVersionId,
        waiter_ids: Vec<u64>,
    ) {
        if waiter_ids.is_empty() {
            return;
        }
        self.version_page_load_waiters
            .entry(version_id)
            .or_default()
            .force_update_ids
            .extend(waiter_ids);
    }

    pub(super) fn take_force_update_page_load_waiters(
        &mut self,
        waiter_ids: Vec<u64>,
    ) -> Vec<tokio::sync::oneshot::Sender<()>> {
        waiter_ids
            .into_iter()
            .filter_map(|waiter_id| {
                self.pending_force_update_page_load_waiters
                    .remove(&waiter_id)
            })
            .collect()
    }

    pub(super) fn watch_page_load_activation(
        &mut self,
        version_id: ServiceWorkerVersionId,
    ) -> tokio::sync::watch::Receiver<()> {
        self.version_page_load_waiters
            .entry(version_id)
            .or_default()
            .activation
            .get_or_insert_with(|| tokio::sync::watch::channel(()).0)
            .subscribe()
    }

    pub(super) fn take_page_load_waiters_for_version(
        &mut self,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<tokio::sync::oneshot::Sender<()>> {
        let waiters = self
            .version_page_load_waiters
            .remove(&version_id)
            .unwrap_or_default();
        if let Some(activation) = waiters.activation {
            activation.send_replace(());
        }
        self.take_force_update_page_load_waiters(waiters.force_update_ids)
    }

    pub(super) fn take_all_page_load_waiters(&mut self) -> Vec<tokio::sync::oneshot::Sender<()>> {
        self.version_page_load_waiters.clear();
        self.pending_force_update_page_load_waiters
            .drain()
            .map(|(_, sender)| sender)
            .collect()
    }
}

pub(super) enum LifecycleProgress {
    Dispatch((SharedRendererServiceWorkerHost, ServiceWorkerLifecycleEvent)),
    FailPendingStarts(Vec<ServiceWorkerPendingStartEvent>, String),
    DispatchActivationFetches(Vec<ServiceWorkerFetchEvent>),
    DispatchActivatedEvents(Vec<ServiceWorkerPendingStartEvent>),
    TerminateHost(SharedRendererServiceWorkerHost),
    FailReplacedWorkerEvents(
        Box<(
            Vec<ServiceWorkerPendingStartEvent>,
            Vec<ServiceWorkerFetchCompletion>,
        )>,
    ),
    ScheduleIdleTimeout(ServiceWorkerIdleTimeout),
    ForceUpdatePageLoadCompleted(Vec<tokio::sync::oneshot::Sender<()>>),
    FetchFailed(Box<(ServiceWorkerFetchJob, String)>),
    StartWorker(Box<ServiceWorkerQueuedLaunch>),
    LookupRegistration(super::jobs::ServiceWorkerRegistrationKey),
    StartMainScriptUpdateCheck(
        Box<(
            ServiceWorkerRegistrationId,
            ServiceWorkerScriptUpdateCheckParams,
        )>,
    ),
}

pub(super) struct ServiceWorkerQueuedLaunch {
    pub(super) params: ServiceWorkerLaunchParams,
    pub(super) host: SharedRendererServiceWorkerHost,
    pub(super) preloaded_script: Option<LoadedServiceWorkerScript>,
}

pub(super) enum ServiceWorkerLifecycleStart {
    Dispatch((SharedRendererServiceWorkerHost, ServiceWorkerLifecycleEvent)),
    Start(Box<ServiceWorkerQueuedLaunch>),
    Queued,
}

pub(super) enum ServiceWorkerMessageStart {
    Dispatch(Box<(SharedRendererServiceWorkerHost, ServiceWorkerMessageEvent)>),
    Start(Box<ServiceWorkerQueuedLaunch>),
    Queued,
    Dropped,
}

pub(super) enum ServiceWorkerNotificationStart {
    Dispatch(
        Box<(
            SharedRendererServiceWorkerHost,
            ServiceWorkerNotificationEvent,
        )>,
    ),
    Start(Box<ServiceWorkerQueuedLaunch>),
    Queued,
    Dropped,
}

pub(super) enum ServiceWorkerPushStart {
    Dispatch(Box<(SharedRendererServiceWorkerHost, ServiceWorkerPushEvent)>),
    Start(Box<ServiceWorkerQueuedLaunch>),
    Queued,
    Dropped,
}

pub(super) enum ServiceWorkerSyncStart {
    Dispatch(Box<(SharedRendererServiceWorkerHost, ServiceWorkerSyncEvent)>),
    Start(Box<ServiceWorkerQueuedLaunch>),
    Queued,
    Dropped,
}

pub(super) enum ServiceWorkerPeriodicSyncStart {
    Dispatch(
        Box<(
            SharedRendererServiceWorkerHost,
            ServiceWorkerPeriodicSyncEvent,
        )>,
    ),
    Start(Box<ServiceWorkerQueuedLaunch>),
    Queued,
    Dropped,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ServiceWorkerFetchResponseDelivery {
    #[default]
    Client,
    LoaderHop,
}

pub(super) struct ServiceWorkerFetchJob {
    pub(super) response_delivery: ServiceWorkerFetchResponseDelivery,
    pub(super) direct_streaming_tx: Option<
        tokio::sync::mpsc::UnboundedSender<super::events::ServiceWorkerDirectFetchStreamEvent>,
    >,
    pub(super) request_body_owner: Option<crate::context_bootstrap::RequestBodyOwner>,
    pub(super) body_stream: Option<crate::context_bootstrap::ReadableStreamClonePayload>,

    pub(super) request: moli_fetch::Request,
    // Only redirects followed during this job transfer network fallback to it.
    pub(super) initial_redirect_count: usize,
    pub(super) internal_id: u64,
    pub(super) owner: Option<ServiceWorkerRunOwner>,
    pub(super) cors_preflight_request_headers: Vec<(String, String)>,
    pub(super) client_id: Option<ServiceWorkerClientId>,
    pub(super) resulting_client_id: Option<ServiceWorkerClientId>,
    pub(super) destination: ServiceWorkerRequestDestination,
    pub(super) is_reload: bool,
    pub(super) metadata: ServiceWorkerFetchRequestMetadata,
    pub(super) request_cookie_report: Option<moli_cookie_jar::StoredCookieQueryReport>,
    pub(super) network_context: AsyncSubresourceNetworkContext,
    pub(super) completion_tx: RendererResourceCompletionSender,
    pub(super) request_client: ResourceRequestClient,
    pub(super) resource_task_runner: crate::network::RendererResourceTaskRunner,
    pub(super) cancel_handle: moli_fetch::FetchCancelHandle,
    pub(super) navigation_preload_cancel_handle: Option<moli_fetch::FetchCancelHandle>,
    /// A raced handler has independent response IO authority while matching
    /// client aborts against the exact original request authority.
    pub(super) router_race_request_cancel_handle: Option<moli_fetch::FetchCancelHandle>,
    pub(super) body_transfer: Option<ServiceWorkerFetchBodyTransfer>,
    pub(super) direct_completion_tx: Option<super::events::ServiceWorkerDirectFetchCompletion>,
}

pub(super) struct ServiceWorkerFetchBodyTransfer {
    pub(super) source_id: crate::types::NetworkBodySourceId,
    pub(super) forwarded: bool,
    pub(super) completion: tokio::sync::oneshot::Receiver<
        Result<Option<crate::types::SubresourceResponseBody>, String>,
    >,
}

impl ServiceWorkerFetchJob {
    pub(super) fn request_cancel_handle(&self) -> &moli_fetch::FetchCancelHandle {
        self.router_race_request_cancel_handle
            .as_ref()
            .unwrap_or(&self.cancel_handle)
    }

    pub(super) fn fork_router_race_delivery(&mut self) -> Self {
        debug_assert_eq!(self.request.method, "GET");
        debug_assert!(self.body_stream.is_none());
        Self {
            response_delivery: self.response_delivery,
            direct_streaming_tx: None,
            initial_redirect_count: self.initial_redirect_count,
            request_body_owner: self.request_body_owner.clone(),
            body_stream: None,
            request: self.request.clone(),
            internal_id: self.internal_id,
            owner: self.owner.clone(),
            cors_preflight_request_headers: self.cors_preflight_request_headers.clone(),
            client_id: self.client_id,
            resulting_client_id: self.resulting_client_id,
            destination: self.destination,
            is_reload: self.is_reload,
            metadata: self.metadata.clone(),
            request_cookie_report: self.request_cookie_report.clone(),
            network_context: self.network_context.clone(),
            completion_tx: self.completion_tx.clone(),
            request_client: self.request_client.clone(),
            resource_task_runner: self.resource_task_runner.clone(),
            cancel_handle: self.cancel_handle.clone(),
            navigation_preload_cancel_handle: None,
            router_race_request_cancel_handle: None,
            streaming_body_source_id: None,
            direct_completion_tx: self.direct_completion_tx.take(),
        }
    }
    pub(super) fn bind_to_owner(&mut self, owner: ServiceWorkerRunOwner) {
        self.owner = Some(owner);
    }

    pub(super) fn owner(&self) -> &ServiceWorkerRunOwner {
        self.owner
            .as_ref()
            .expect("pending ServiceWorker fetch jobs must have an exact run owner")
    }

    pub(super) fn version_id(&self) -> ServiceWorkerVersionId {
        self.owner().version_id()
    }

    pub(super) fn is_bound_to_owner(&self, owner: &ServiceWorkerRunOwner) -> bool {
        self.owner.as_ref() == Some(owner)
    }

    pub(super) fn run_identity(&self) -> &RendererServiceWorkerRunIdentity {
        self.owner().run_identity()
    }

    pub(super) fn cancel_pending_navigation_preload(&mut self) {
        if let Some(cancel_handle) = self.navigation_preload_cancel_handle.take() {
            cancel_handle.cancel();
        }
    }

    pub(super) fn clear_pending_navigation_preload_cancel_handle(&mut self) {
        self.navigation_preload_cancel_handle = None;
    }
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerReadyJob {
    pub(super) request_id: ServiceWorkerReadyRequestId,
    pub(super) document_owner: crate::window_document_identity::WindowDocumentOwner,
    pub(super) completion_tx: RendererPageServiceWorkerTaskSender,
    pub(super) document_url: Url,
    pub(super) storage_key: String,
    pub(super) subscription: ServiceWorkerDocumentSubscription,
}

impl ServiceWorkerReadyJob {
    pub(super) fn publish_locked(
        self,
        state: &mut ServiceWorkerRuntimeState,
        registration: ServiceWorkerRegistrationSnapshot,
    ) {
        let Some(window) =
            state.window_for_document_subscription(self.subscription, &self.completion_tx)
        else {
            return;
        };
        let registration = state.export_registration(Arc::new(registration), Some(&window));
        let _ = self
            .completion_tx
            .send_service_worker_ready(ServiceWorkerReadyCompletion {
                request_id: self.request_id,
                document_owner: self.document_owner,
                registration,
            });
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct ServiceWorkerDocumentSubscription {
    client_id: ServiceWorkerClientId,
    initial_document_owner: WindowDocumentOwner,
}

pub(super) struct ServiceWorkerRegistrationSubscription {
    pub(super) window: Weak<ServiceWorkerWindowSubscription>,
    pub(super) workers: Vec<(ServiceWorkerVersionId, Weak<ServiceWorkerObjectObservation>)>,
}

impl ServiceWorkerRegistrationSubscription {
    pub(super) fn observe_worker(
        &mut self,
        version_id: ServiceWorkerVersionId,
        observation: &Arc<ServiceWorkerObjectObservation>,
    ) {
        // Lookups can export many simultaneous candidates. Sweep the tail on
        // export and the whole list when the registration changes state.
        while self
            .workers
            .last()
            .is_some_and(|(_, observer)| observer.strong_count() == 0)
        {
            self.workers.pop();
        }
        self.workers.push((version_id, Arc::downgrade(observation)));
    }
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerWorkerLifecycleWatcher {
    pub(super) owner: ServiceWorkerRunOwner,
    pub(super) completion_tx: tokio::sync::mpsc::WeakUnboundedSender<WorkerMessage>,
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerWorkerClientLifecycleWatcher {
    pub(super) scope_url: Url,
    pub(super) storage_key: String,
    pub(super) completion_tx: tokio::sync::mpsc::WeakUnboundedSender<WorkerMessage>,
}

pub(super) struct ServiceWorkerLifecycleNotificationDelivery {
    pub(super) completion_tx: tokio::sync::mpsc::UnboundedSender<WorkerMessage>,
    pub(super) task: super::snapshots::ServiceWorkerRegistrationTask,
}

impl ServiceWorkerLifecycleNotificationDelivery {
    pub(super) fn send(self) {
        let _ = self.completion_tx.send(WorkerMessage::ServiceWorkerRegistrationTask(Box::new(
            self.task,
        )));
    }
}

impl ServiceWorkerRuntimeState {
    pub(super) fn document_subscription(
        &self,
        client_id: ServiceWorkerClientId,
        sender: &RendererPageServiceWorkerTaskSender,
    ) -> Option<ServiceWorkerDocumentSubscription> {
        let client = self.live_clients.get(&client_id)?;
        let ServiceWorkerClientEndpoint::Page(client_sender) = &client.endpoint else {
            return None;
        };
        if !client_sender.same_internal_route_as(sender) {
            return None;
        }
        client.document_subscription()
    }

    pub(super) fn window_for_document_subscription(
        &mut self,
        subscription: ServiceWorkerDocumentSubscription,
        sender: &RendererPageServiceWorkerTaskSender,
    ) -> Option<Arc<ServiceWorkerWindowSubscription>> {
        // A navigation can preserve both the Window and the Page route.
        if self.document_subscription(subscription.client_id, sender) == Some(subscription) {
            return self.window_subscription_for_client(subscription.client_id);
        }
        None
    }

    pub(super) fn window_subscription_for_client(
        &mut self,
        client_id: ServiceWorkerClientId,
    ) -> Option<Arc<ServiceWorkerWindowSubscription>> {
        self.live_clients.get_mut(&client_id)?.window_subscription()
    }

    #[cfg(test)]
    pub(super) fn observe_registration_for_window_client(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        client_id: ServiceWorkerClientId,
    ) {
        if let Some(window) = self.window_subscription_for_client(client_id) {
            self.registration_subscription(registration_id, &window);
        }
    }

    pub(super) fn registration_subscription(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        window: &Arc<ServiceWorkerWindowSubscription>,
    ) -> Option<&mut ServiceWorkerRegistrationSubscription> {
        if !self.registrations.contains_key(&registration_id) {
            return None;
        }
        let subscriptions = self
            .lifecycle_subscriptions
            .entry(registration_id)
            .or_default();
        subscriptions.retain(|subscription| subscription.window.strong_count() != 0);
        if let Some(index) = subscriptions.iter().position(|subscription| {
            std::ptr::eq(subscription.window.as_ptr(), Arc::as_ptr(window))
        }) {
            return Some(&mut subscriptions[index]);
        }
        subscriptions.push(ServiceWorkerRegistrationSubscription {
            window: Arc::downgrade(window),
            workers: Vec::new(),
        });
        subscriptions.last_mut()
    }

    pub(super) fn retire_ready_jobs(&mut self, client_id: ServiceWorkerClientId) {
        self.pending_ready_jobs
            .retain(|job| job.subscription.client_id != client_id);
    }
}

#[derive(Clone, Debug)]
pub(super) enum ServiceWorkerClientEndpoint {
    /// A Window client reserved before its PageVm owns a concrete scheduler
    /// route. It cannot receive Page callbacks until promotion installs the
    /// exact root-Document sender.
    ReservedPage {
        bypass_service_worker: bool,
    },
    Page(RendererPageServiceWorkerTaskSender),
    PendingWorker,
    Worker(tokio::sync::mpsc::UnboundedSender<WorkerMessage>),
}

impl ServiceWorkerClientEndpoint {
    pub(super) fn page_task_sender(&self) -> Option<RendererPageServiceWorkerTaskSender> {
        match self {
            Self::Page(sender) => Some(sender.clone()),
            Self::ReservedPage { .. } | Self::PendingWorker => None,
            Self::Worker(_) => None,
        }
    }

    pub(super) fn send_client_message(
        &self,
        source_for_window: Option<(ServiceWorkerWindowClientTarget, ServiceWorkerObjectInfo)>,
        payload: crate::structured_clone::V8StructuredClonePayload,
    ) -> bool {
        match self {
            Self::Page(sender) => {
                let Some((target, source)) = source_for_window else {
                    return false;
                };
                sender
                    .publish_service_worker_client_message(ServiceWorkerClientMessagePublication {
                        target,
                        source,
                        payload,
                    })
                    .is_ok()
            }
            Self::ReservedPage { .. } | Self::PendingWorker => false,
            Self::Worker(sender) => sender
                .send(WorkerMessage::ServiceWorkerClientMessage(Box::new(
                    crate::types::ServiceWorkerClientMessageData {
                        source_version_id,
                        source_script_url,
                        source_state,
                        payload,
                    },
                )))
                .is_ok(),
        }
    }
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClient {
    pub(super) id: ServiceWorkerClientId,
    pub(super) exposed_id: String,
    pub(super) creation_url: Url,
    // Local documents with inherited control use the creator's scope matching URL.
    pub(super) document_url: Url,
    pub(super) client_type: ServiceWorkerClientType,
    pub(super) frame_type: ServiceWorkerClientFrameType,
    pub(super) visibility_state: ServiceWorkerClientVisibilityState,
    pub(super) storage_key: String,
    pub(super) secure_context: bool,
    pub(super) execution_ready: bool,
    pub(super) discarded_or_frozen: bool,
    pub(super) window_document: Option<ServiceWorkerClientDocument>,
    pub(super) window_subscription: Option<Arc<ServiceWorkerWindowSubscription>>,
    pub(super) endpoint: ServiceWorkerClientEndpoint,
    pub(super) focused: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ServiceWorkerClientDocument {
    pub(super) owner: WindowDocumentOwner,
    // document.open() changes the task owner of the surviving Document.
    initial_owner: WindowDocumentOwner,
}

impl ServiceWorkerClientDocument {
    pub(super) fn new(owner: WindowDocumentOwner) -> Self {
        Self {
            owner,
            initial_owner: owner,
        }
    }
}

impl ServiceWorkerClient {
    pub(super) fn window_subscription(&mut self) -> Option<Arc<ServiceWorkerWindowSubscription>> {
        let ServiceWorkerClientEndpoint::Page(sender) = &self.endpoint else {
            return None;
        };
        let document = self.window_document?;
        Some(
            self.window_subscription
                .get_or_insert_with(|| {
                    Arc::new(ServiceWorkerWindowSubscription::new(
                        document.owner.window_identity(),
                        self.storage_key.clone(),
                        sender.clone(),
                    ))
                })
                .clone(),
        )
    }

    fn document_subscription(&self) -> Option<ServiceWorkerDocumentSubscription> {
        self.window_completion_target()?;
        Some(ServiceWorkerDocumentSubscription {
            client_id: self.id,
            initial_document_owner: self.window_document?.initial_owner,
        })
    }

    pub(super) fn document_owner(&self) -> Option<WindowDocumentOwner> {
        self.window_document.map(|document| document.owner)
    }

    pub(super) fn send_controller_change(
        &self,
        controller: Option<ServiceWorkerObjectInfo>,
    ) -> bool {
        match &self.endpoint {
            ServiceWorkerClientEndpoint::Page(sender) => {
                let Some(target) = self.window_completion_target() else {
                    return false;
                };
                sender
                    .send_service_worker_controller_change(
                        ServiceWorkerControllerChangeCompletion { target, controller },
                    )
                    .is_ok()
            }
            ServiceWorkerClientEndpoint::ReservedPage { .. }
            | ServiceWorkerClientEndpoint::PendingWorker => false,
            ServiceWorkerClientEndpoint::Worker(sender) => sender
                .send(WorkerMessage::ServiceWorkerControllerChange)
                .is_ok(),
        }
    }

    pub(super) fn window_completion_target(&self) -> Option<ServiceWorkerWindowClientTarget> {
        if self.client_type != ServiceWorkerClientType::Window {
            return None;
        }
        Some(ServiceWorkerWindowClientTarget {
            client_id: self.id,
            document_owner: self.document_owner()?,
        })
    }
}

#[cfg(test)]
mod target_run_identity_tests {
    use super::{
        RendererServiceWorkerTargetRunResidence, ServiceWorkerRegistrationId,
        ServiceWorkerRuntimeState, ServiceWorkerVersionId,
    };
    use crate::runtime::{
        RendererServiceWorkerConsoleMessage, RendererServiceWorkerRunIdentity,
        RendererServiceWorkerTargetEvent,
    };
    use crate::service_worker_runtime::target_output_streams::drain_service_worker_target_events_for_test;
    use url::Url;

    #[test]
    fn one_host_identity_reuses_one_target_run_projection() {
        let mut residence = RendererServiceWorkerTargetRunResidence::default();
        let run = RendererServiceWorkerRunIdentity::fresh();

        let first = residence
            .observe_run(run.clone())
            .expect("first run-specific fact should establish an identity");
        let second = residence
            .observe_run(run)
            .expect("same host identity should observe the established run");

        assert_eq!(first, second);
        assert_eq!(residence.active_run(), Some(first));
    }

    #[test]
    fn retirement_blocks_late_facts_and_accepts_a_fresh_host_identity() {
        let mut residence = RendererServiceWorkerTargetRunResidence::default();
        let first_run = RendererServiceWorkerRunIdentity::fresh();
        let retired = residence
            .retire_run(first_run.clone())
            .expect("a stop terminal may establish and immediately retire a failed run");

        assert!(
            residence.observe_run(first_run).is_none(),
            "late facts must not reopen the retired renderer run"
        );

        let next_run = RendererServiceWorkerRunIdentity::fresh();
        let restarted = residence
            .observe_run(next_run)
            .expect("a fresh worker host should establish a fresh exact run");
        assert_ne!(retired, restarted);
        assert_eq!(residence.active_run(), Some(restarted));
    }

    #[test]
    #[should_panic(expected = "must not replace a live renderer run")]
    fn a_different_host_identity_cannot_replace_a_live_run() {
        let mut residence = RendererServiceWorkerTargetRunResidence::default();
        residence
            .observe_run(RendererServiceWorkerRunIdentity::fresh())
            .expect("test run should become live");

        let _ = residence.observe_run(RendererServiceWorkerRunIdentity::fresh());
    }

    #[test]
    fn version_facts_do_not_manufacture_a_worker_run() {
        let (mut state, mut target_output_rx) =
            ServiceWorkerRuntimeState::new_with_target_output_for_test();
        let registration_id = ServiceWorkerRegistrationId(1);
        let version_id = ServiceWorkerVersionId(7);
        state.record_target_created(
            registration_id,
            version_id,
            Url::parse("https://example.test/service-worker.js").unwrap(),
            Url::parse("https://example.test/").unwrap(),
        );
        drain_service_worker_target_events_for_test(&mut target_output_rx);

        assert!(state.record_target_version_updated(version_id));
        assert!(state.record_target_destroyed(version_id));

        let events = drain_service_worker_target_events_for_test(&mut target_output_rx);
        assert!(matches!(
            events.as_slice(),
            [
                RendererServiceWorkerTargetEvent::VersionUpdated { .. },
                RendererServiceWorkerTargetEvent::Destroyed {
                    active_run: None,
                    ..
                }
            ]
        ));
    }

    #[test]
    fn target_event_producer_carries_one_identity_across_one_run() {
        let (mut state, mut target_output_rx) =
            ServiceWorkerRuntimeState::new_with_target_output_for_test();
        let registration_id = ServiceWorkerRegistrationId(1);
        let version_id = ServiceWorkerVersionId(7);
        state.record_target_created(
            registration_id,
            version_id,
            Url::parse("https://example.test/service-worker.js").unwrap(),
            Url::parse("https://example.test/").unwrap(),
        );
        assert!(matches!(
            drain_service_worker_target_events_for_test(&mut target_output_rx).as_slice(),
            [RendererServiceWorkerTargetEvent::Created { .. }]
        ));

        let run = RendererServiceWorkerRunIdentity::fresh();
        assert!(state.record_target_console_message(
            version_id,
            run.clone(),
            RendererServiceWorkerConsoleMessage {
                reported_by_inspector: false,
                message: "before Started".to_owned(),
                args: Vec::new(),
                stack: None,
            },
        ));
        assert!(state.record_target_started(version_id, run.clone()));
        assert!(state.record_target_stopped(version_id, run.clone(), "idle_timeout"));

        let events = drain_service_worker_target_events_for_test(&mut target_output_rx);
        let [
            RendererServiceWorkerTargetEvent::Console {
                run: console_run, ..
            },
            RendererServiceWorkerTargetEvent::Started {
                run: started_run, ..
            },
            RendererServiceWorkerTargetEvent::Stopped {
                run: stopped_run, ..
            },
        ] = events.as_slice()
        else {
            panic!("one run should publish console/start/stop in source order: {events:?}");
        };
        assert_eq!(console_run, started_run);
        assert_eq!(started_run, stopped_run);

        assert!(
            !state.record_target_console_message(
                version_id,
                run,
                RendererServiceWorkerConsoleMessage {
                    reported_by_inspector: false,
                    message: "late old run".to_owned(),
                    args: Vec::new(),
                    stack: None,
                },
            ),
            "a late local callback must not republish the retired exact run"
        );
        let restarted = RendererServiceWorkerRunIdentity::fresh();
        assert!(state.record_target_console_message(
            version_id,
            restarted,
            RendererServiceWorkerConsoleMessage {
                reported_by_inspector: false,
                message: "new run".to_owned(),
                args: Vec::new(),
                stack: None,
            },
        ));
        let restarted_events = drain_service_worker_target_events_for_test(&mut target_output_rx);
        let [
            RendererServiceWorkerTargetEvent::Console {
                run: restarted_run, ..
            },
        ] = restarted_events.as_slice()
        else {
            panic!("the later worker host should publish one fresh exact run");
        };
        assert_ne!(stopped_run, restarted_run);
    }
}
