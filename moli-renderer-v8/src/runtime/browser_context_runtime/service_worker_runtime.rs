#[cfg(feature = "devtools")]
use crate::runtime::WorkerInspectorError;
#[cfg(feature = "devtools")]
use anyhow::Result;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use parking_lot::Mutex;
use url::Url;

use crate::page_task_queue::RendererPageServiceWorkerTaskSender;
#[cfg(feature = "devtools")]
use crate::runtime::{RendererRuntimeInspectorMessage, RendererRuntimeInspectorResponseSender};
use crate::service_worker_runtime::{
    ServiceWorkerClientFrameType, ServiceWorkerClientId, ServiceWorkerRuntimeOwnerWake,
    ServiceWorkerRuntimeOwnerWakeSender, ServiceWorkerWindowClientDocument,
};
#[cfg(feature = "devtools")]
use crate::service_worker_runtime::{ServiceWorkerRegistrationId, ServiceWorkerVersionId};
use crate::types::ServiceWorkerWindowSubscription;
use crate::window_document_identity::WindowDocumentOwner;
use crate::worker_owner_wake::WorkerOwnerWakeRoutes;

use super::RendererBrowserContextRuntime;

/// Keeps the full Service Worker registry dormant while retaining the small
/// amount of browser-context state that must exist before first use.
pub(super) struct LazyServiceWorkerRuntime {
    state: Mutex<LazyServiceWorkerRuntimeState>,
    resource_store: crate::ServiceWorkerResourceStore,
    restored_worker_context_runtime: super::RendererWorkerContextRuntime,
    browser_resource_runtime: crate::network::BrowserResourceRuntimeBinding,
    client_id_allocator: crate::service_worker_runtime::ServiceWorkerClientIdAllocator,
    browser_context_runtime_id: crate::runtime::RendererBrowserContextRuntimeId,
    output_transport: crate::runtime::RendererOutputTransportSenderSlot,
    storage_bucket_store: Mutex<Option<crate::context_bootstrap::SharedStorageBucketStore>>,
}

enum LazyServiceWorkerRuntimeState {
    Deferred {
        owner_wake_senders: WorkerOwnerWakeRoutes<ServiceWorkerRuntimeOwnerWake>,
        window_clients: HashMap<ServiceWorkerClientId, DeferredServiceWorkerWindowClient>,
        #[cfg(feature = "devtools")]
        force_update_on_page_load: bool,
        #[cfg(feature = "devtools")]
        pause_new_workers_on_start: bool,
        #[cfg(feature = "devtools")]
        related_pause_on_start_policies: Vec<(u64, u64, String, String)>,
    },
    Live(crate::service_worker_runtime::ServiceWorkerRuntimeService),
}

struct DeferredServiceWorkerWindowClient {
    document_url: Url,
    storage_key: String,
    frame_type: ServiceWorkerClientFrameType,
    document_owner: Option<WindowDocumentOwner>,
    completion_tx: RendererPageServiceWorkerTaskSender,
    retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
}

impl std::fmt::Debug for LazyServiceWorkerRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LazyServiceWorkerRuntime")
            .field("initialized", &self.is_initialized())
            .finish()
    }
}

impl LazyServiceWorkerRuntime {
    pub(super) fn new(
        resource_store: crate::ServiceWorkerResourceStore,
        restored_worker_context_runtime: super::RendererWorkerContextRuntime,
        browser_resource_runtime: crate::network::BrowserResourceRuntimeBinding,
        browser_context_runtime_id: crate::runtime::RendererBrowserContextRuntimeId,
        output_transport: crate::runtime::RendererOutputTransportSenderSlot,
    ) -> Self {
        Self {
            state: Mutex::new(LazyServiceWorkerRuntimeState::Deferred {
                owner_wake_senders: WorkerOwnerWakeRoutes::default(),
                window_clients: HashMap::new(),
                #[cfg(feature = "devtools")]
                force_update_on_page_load: false,
                #[cfg(feature = "devtools")]
                pause_new_workers_on_start: false,
                #[cfg(feature = "devtools")]
                related_pause_on_start_policies: Vec::new(),
            }),
            resource_store,
            restored_worker_context_runtime,
            browser_resource_runtime,
            client_id_allocator: Default::default(),
            browser_context_runtime_id,
            output_transport,
            storage_bucket_store: Mutex::new(None),
        }
    }

    pub(super) fn get_or_init(&self) -> crate::service_worker_runtime::ServiceWorkerRuntimeService {
        let mut state = self.state.lock();
        if let LazyServiceWorkerRuntimeState::Live(service) = &*state {
            return service.clone();
        }
        let LazyServiceWorkerRuntimeState::Deferred {
            owner_wake_senders,
            window_clients,
            #[cfg(feature = "devtools")]
            force_update_on_page_load,
            #[cfg(feature = "devtools")]
            pause_new_workers_on_start,
            #[cfg(feature = "devtools")]
            related_pause_on_start_policies,
        } = &mut *state
        else {
            unreachable!();
        };
        let owner_wake_senders = std::mem::take(owner_wake_senders);
        let window_clients = std::mem::take(window_clients);
        #[cfg(feature = "devtools")]
        let force_update_on_page_load = *force_update_on_page_load;
        #[cfg(feature = "devtools")]
        let pause_new_workers_on_start = *pause_new_workers_on_start;
        #[cfg(feature = "devtools")]
        let related_pause_on_start_policies = std::mem::take(related_pause_on_start_policies);
        let service = crate::service_worker_runtime::
            new_service_worker_runtime_service_with_resource_store_and_browser_resource_runtime_binding(
                self.resource_store.clone(),
                self.restored_worker_context_runtime.clone(),
                self.browser_resource_runtime.clone(),
                self.client_id_allocator.clone(),
                self.browser_context_runtime_id,
                self.output_transport.clone(),
            );
        if let Some(store) = self.storage_bucket_store.lock().clone() {
            service.bind_storage_bucket_store(store);
        }
        for sender in owner_wake_senders.into_senders() {
            service.add_owner_wake_sender(sender);
        }
        #[cfg(feature = "devtools")]
        service.set_force_update_on_page_load_for_devtools(force_update_on_page_load);
        #[cfg(feature = "devtools")]
        service.set_pause_new_workers_on_start_for_devtools(pause_new_workers_on_start);
        #[cfg(feature = "devtools")]
        service.set_related_pause_on_start_policies_for_devtools(related_pause_on_start_policies);
        for (client_id, client) in window_clients {
            let inserted = service.register_allocated_client_with_storage_key(
                client_id,
                client.document_url.into(),
                client.storage_key,
                client.frame_type,
                client.document_owner,
                client.completion_tx,
                client.retained_window,
            );
            debug_assert!(inserted, "deferred Service Worker client id must be unique");
        }
        *state = LazyServiceWorkerRuntimeState::Live(service.clone());
        service
    }

    pub(super) fn bind_storage_bucket_store(
        &self,
        store: crate::context_bootstrap::SharedStorageBucketStore,
    ) {
        let state = self.state.lock();
        *self.storage_bucket_store.lock() = Some(store.clone());
        if let LazyServiceWorkerRuntimeState::Live(service) = &*state {
            service.bind_storage_bucket_store(store);
        }
    }

    pub(super) fn get(&self) -> Option<crate::service_worker_runtime::ServiceWorkerRuntimeService> {
        let state = self.state.lock();
        let LazyServiceWorkerRuntimeState::Live(service) = &*state else {
            return None;
        };
        Some(service.clone())
    }

    pub(super) async fn for_main_resource_navigation(
        &self,
        document_url: &Url,
        storage_key: &str,
    ) -> Option<crate::service_worker_runtime::ServiceWorkerRuntimeService> {
        if let Some(service) = self.get() {
            service
                .prepare_client_registrations(document_url, storage_key, None)
                .await;
            return Some(service);
        }
        // Do not allocate a registry for profiles without a matching scope.
        let rows = match self
            .resource_store
            .registrations_for_url(storage_key, document_url)
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "could not restore Service Worker registrations for navigation");
                return self.get();
            }
        };
        if rows.is_empty() {
            return self.get();
        }
        let service = self.get_or_init();
        service
            .prepare_client_registrations(document_url, storage_key, Some(rows))
            .await;
        Some(service)
    }

    pub(super) fn is_initialized(&self) -> bool {
        matches!(*self.state.lock(), LazyServiceWorkerRuntimeState::Live(_))
    }

    pub(super) fn allocate_client_id(
        &self,
    ) -> crate::service_worker_runtime::ServiceWorkerClientId {
        self.client_id_allocator.allocate()
    }

    pub(super) fn register_window_client(
        &self,
        client_id: ServiceWorkerClientId,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<WindowDocumentOwner>,
        completion_tx: RendererPageServiceWorkerTaskSender,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> bool {
        let service = {
            let mut state = self.state.lock();
            match &mut *state {
                LazyServiceWorkerRuntimeState::Deferred { window_clients, .. } => {
                    // A deferred runtime has no active controller to inherit.
                    let client = DeferredServiceWorkerWindowClient {
                        document_url: document.url,
                        storage_key,
                        frame_type,
                        document_owner,
                        completion_tx,
                        retained_window,
                    };
                    return match window_clients.entry(client_id) {
                        Entry::Vacant(entry) => {
                            entry.insert(client);
                            true
                        }
                        Entry::Occupied(_) => false,
                    };
                }
                LazyServiceWorkerRuntimeState::Live(service) => service.clone(),
            }
        };
        service.register_allocated_client_with_storage_key(
            client_id,
            document,
            storage_key,
            frame_type,
            document_owner,
            completion_tx,
            retained_window,
        )
    }

    pub(super) fn update_window_client(
        &self,
        client_id: ServiceWorkerClientId,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<WindowDocumentOwner>,
        completion_tx: Option<RendererPageServiceWorkerTaskSender>,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> bool {
        let service = {
            let mut state = self.state.lock();
            match &mut *state {
                LazyServiceWorkerRuntimeState::Deferred { window_clients, .. } => {
                    let Some(client) = window_clients.get_mut(&client_id) else {
                        return false;
                    };
                    client.document_url = document.url;
                    client.storage_key = storage_key;
                    client.frame_type = frame_type;
                    client.document_owner = document_owner;
                    if let Some(completion_tx) = completion_tx {
                        client.completion_tx = completion_tx;
                    }
                    client.retained_window = retained_window;
                    return true;
                }
                LazyServiceWorkerRuntimeState::Live(service) => service.clone(),
            }
        };
        if let Some(completion_tx) = completion_tx {
            service.update_client_document_with_storage_key_and_completion_sender(
                client_id,
                document,
                storage_key,
                frame_type,
                document_owner,
                completion_tx,
                retained_window,
            )
        } else {
            service.update_client_document_with_storage_key(
                client_id,
                document.url,
                storage_key,
                frame_type,
                document_owner,
            )
        }
    }

    pub(super) fn rebind_window_client_document(
        &self,
        client_id: ServiceWorkerClientId,
        previous: WindowDocumentOwner,
        current: WindowDocumentOwner,
        document_url: Url,
    ) -> bool {
        let service = {
            let mut state = self.state.lock();
            match &mut *state {
                LazyServiceWorkerRuntimeState::Deferred { window_clients, .. } => {
                    let Some(client) = window_clients.get_mut(&client_id) else {
                        return false;
                    };
                    if client.document_owner != Some(previous) || !previous.same_window(current) {
                        return false;
                    }
                    client.document_owner = Some(current);
                    client.document_url = document_url;
                    return true;
                }
                LazyServiceWorkerRuntimeState::Live(service) => service.clone(),
            }
        };
        service.rebind_window_client_document(client_id, previous, current, document_url)
    }

    pub(super) fn unregister_client(&self, client_id: ServiceWorkerClientId) {
        let service = {
            let mut state = self.state.lock();
            match &mut *state {
                LazyServiceWorkerRuntimeState::Deferred { window_clients, .. } => {
                    window_clients.remove(&client_id);
                    return;
                }
                LazyServiceWorkerRuntimeState::Live(service) => service.clone(),
            }
        };
        service.unregister_client(client_id);
    }

    pub(super) fn deferred_window_client_count(&self) -> usize {
        let state = self.state.lock();
        match &*state {
            LazyServiceWorkerRuntimeState::Deferred { window_clients, .. } => window_clients.len(),
            LazyServiceWorkerRuntimeState::Live(_) => 0,
        }
    }

    pub(super) fn add_owner_wake_sender(&self, sender: ServiceWorkerRuntimeOwnerWakeSender) {
        let mut state = self.state.lock();
        match &mut *state {
            LazyServiceWorkerRuntimeState::Deferred {
                owner_wake_senders, ..
            } => owner_wake_senders.register(sender),
            LazyServiceWorkerRuntimeState::Live(service) => service.add_owner_wake_sender(sender),
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn set_force_update_on_page_load(&self, force_update: bool) {
        let mut state = self.state.lock();
        match &mut *state {
            LazyServiceWorkerRuntimeState::Deferred {
                #[cfg(feature = "devtools")]
                force_update_on_page_load,
                ..
            } => *force_update_on_page_load = force_update,
            LazyServiceWorkerRuntimeState::Live(service) =>
            {
                #[cfg(feature = "devtools")]
                service.set_force_update_on_page_load_for_devtools(force_update)
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn force_update_on_page_load(&self) -> bool {
        let state = self.state.lock();
        match &*state {
            LazyServiceWorkerRuntimeState::Deferred {
                #[cfg(feature = "devtools")]
                force_update_on_page_load,
                ..
            } => *force_update_on_page_load,
            LazyServiceWorkerRuntimeState::Live(service) => {
                service.force_update_on_page_load_for_devtools()
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn set_pause_new_workers_on_start(&self, pause: bool) {
        let mut state = self.state.lock();
        match &mut *state {
            LazyServiceWorkerRuntimeState::Deferred {
                #[cfg(feature = "devtools")]
                pause_new_workers_on_start,
                ..
            } => *pause_new_workers_on_start = pause,
            LazyServiceWorkerRuntimeState::Live(service) =>
            {
                #[cfg(feature = "devtools")]
                service.set_pause_new_workers_on_start_for_devtools(pause)
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn pause_new_workers_on_start(&self) -> bool {
        let state = self.state.lock();
        match &*state {
            LazyServiceWorkerRuntimeState::Deferred {
                #[cfg(feature = "devtools")]
                pause_new_workers_on_start,
                ..
            } => *pause_new_workers_on_start,
            LazyServiceWorkerRuntimeState::Live(service) => {
                service.pause_new_workers_on_start_for_devtools()
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn set_related_pause_on_start_policies(
        &self,
        policies: Vec<(u64, u64, String, String)>,
    ) {
        let mut state = self.state.lock();
        match &mut *state {
            LazyServiceWorkerRuntimeState::Deferred {
                #[cfg(feature = "devtools")]
                related_pause_on_start_policies,
                ..
            } => *related_pause_on_start_policies = policies,
            LazyServiceWorkerRuntimeState::Live(service) =>
            {
                #[cfg(feature = "devtools")]
                service.set_related_pause_on_start_policies_for_devtools(policies)
            }
        }
    }
}

impl RendererBrowserContextRuntime {
    /// Bind the partition's CacheStorage backend without initializing the
    /// Service Worker registry or starting a restored worker.
    pub fn bind_storage_bucket_store(
        &self,
        store: crate::context_bootstrap::SharedStorageBucketStore,
    ) {
        self.inner
            .service_worker_runtime
            .bind_storage_bucket_store(store);
    }

    #[cfg(feature = "devtools")]
    fn service_worker_runtime_for_existing_registration(
        &self,
    ) -> Option<crate::service_worker_runtime::ServiceWorkerRuntimeService> {
        let runtime = &self.inner.service_worker_runtime;
        runtime.get().or_else(|| {
            (!runtime.resource_store.is_empty_for_inspection()).then(|| runtime.get_or_init())
        })
    }

    pub(crate) fn add_service_worker_owner_wake_sender(
        &self,
        sender: ServiceWorkerRuntimeOwnerWakeSender,
    ) {
        self.inner
            .service_worker_runtime
            .add_owner_wake_sender(sender);
    }

    pub(crate) fn drain_service_worker_service_lane(&self) -> usize {
        self.inner
            .service_worker_runtime
            .get()
            .map_or(0, |runtime| runtime.drain_service_lane())
    }

    #[cfg(feature = "devtools")]
    pub fn attach_service_worker_runtime_inspector_session(
        &self,
        version_id: u64,
        inspector_session_id: Option<String>,
    ) -> bool {
        self.service_worker_runtime_for_existing_registration()
            .is_some_and(|runtime| {
                runtime.attach_runtime_inspector_session(
                    ServiceWorkerVersionId::from_u64_for_binding(version_id),
                    inspector_session_id,
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub async fn dispatch_service_worker_runtime_protocol_message(
        &self,
        version_id: u64,
        inspector_session_id: Option<String>,
        raw_json: String,
    ) -> Result<Vec<RendererRuntimeInspectorMessage>> {
        let Some(runtime) = self.service_worker_runtime_for_existing_registration() else {
            return Err(WorkerInspectorError::ServiceUnavailable.into());
        };
        runtime
            .dispatch_runtime_protocol_message(
                ServiceWorkerVersionId::from_u64_for_binding(version_id),
                inspector_session_id,
                raw_json,
            )
            .await
    }

    #[cfg(feature = "devtools")]
    pub async fn dispatch_service_worker_runtime_protocol_message_with_deferred_response(
        &self,
        version_id: u64,
        inspector_session_id: Option<String>,
        raw_json: String,
        deferred_response: RendererRuntimeInspectorResponseSender,
    ) -> Result<Vec<RendererRuntimeInspectorMessage>> {
        let Some(runtime) = self.service_worker_runtime_for_existing_registration() else {
            return Err(WorkerInspectorError::ServiceUnavailable.into());
        };
        runtime
            .dispatch_runtime_protocol_message_with_deferred_response(
                ServiceWorkerVersionId::from_u64_for_binding(version_id),
                inspector_session_id,
                raw_json,
                deferred_response,
            )
            .await
    }

    #[cfg(feature = "devtools")]
    pub async fn dispatch_service_worker_runtime_protocol_message_with_devtools_session_response(
        &self,
        version_id: u64,
        inspector_session_id: String,
        raw_json: String,
        response: RendererRuntimeInspectorResponseSender,
    ) -> Result<crate::runtime::CompletedWorkerRuntimeInspectorCommandDispatch> {
        let Some(runtime) = self.service_worker_runtime_for_existing_registration() else {
            return Err(WorkerInspectorError::ServiceUnavailable.into());
        };
        runtime
            .dispatch_runtime_protocol_message_with_devtools_session_response(
                ServiceWorkerVersionId::from_u64_for_binding(version_id),
                inspector_session_id,
                raw_json,
                response,
            )
            .await
    }

    #[cfg(feature = "devtools")]
    pub fn detach_service_worker_runtime_inspector_session(
        &self,
        version_id: u64,
        inspector_session_id: Option<String>,
    ) -> Option<tokio::sync::oneshot::Receiver<anyhow::Result<()>>> {
        self.service_worker_runtime_for_existing_registration()
            .and_then(|runtime| {
                runtime.detach_runtime_inspector_session(
                    ServiceWorkerVersionId::from_u64_for_binding(version_id),
                    inspector_session_id,
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub fn unregister_service_worker_scope_for_devtools(
        &self,
        scope_url: &url::Url,
    ) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_unregister_scope(scope_url)
            })
    }

    #[cfg(feature = "devtools")]
    pub fn start_service_worker_for_devtools(&self, scope_url: &url::Url) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_start_worker_for_scope(scope_url)
            })
    }

    #[cfg(feature = "devtools")]
    pub fn stop_service_worker_for_devtools(&self, version_id: u64) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_stop_worker_version(ServiceWorkerVersionId::from_u64_for_binding(
                    version_id,
                ))
            })
    }

    #[cfg(feature = "devtools")]
    pub fn stop_all_service_workers_for_devtools(&self) -> Result<usize, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(0), |runtime| runtime.devtools_stop_all_workers())
    }

    #[cfg(feature = "devtools")]
    pub fn skip_waiting_service_worker_for_devtools(
        &self,
        scope_url: &url::Url,
    ) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_skip_waiting_for_scope(scope_url)
            })
    }

    #[cfg(feature = "devtools")]
    pub fn update_service_worker_registration_for_devtools(
        &self,
        scope_url: &url::Url,
    ) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_update_registration_for_scope(scope_url, self.clone())
            })
    }

    #[cfg(feature = "devtools")]
    pub fn set_service_worker_force_update_on_page_load_for_devtools(&self, force_update: bool) {
        self.inner
            .service_worker_runtime
            .set_force_update_on_page_load(force_update);
    }

    pub fn service_worker_force_update_on_page_load_for_devtools(&self) -> bool {
        self.inner
            .service_worker_runtime
            .force_update_on_page_load()
    }

    #[cfg(feature = "devtools")]
    pub fn controlled_service_worker_window_client_urls_for_devtools(
        &self,
        registration_id: u64,
        version_id: u64,
    ) -> Vec<String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or_else(Vec::new, |runtime| {
                runtime.controlled_window_client_urls_for_version_for_devtools(
                    ServiceWorkerRegistrationId::from_u64_for_binding(registration_id),
                    ServiceWorkerVersionId::from_u64_for_binding(version_id),
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub fn controlled_service_worker_window_client_ids_for_devtools(
        &self,
        registration_id: u64,
        version_id: u64,
    ) -> Vec<u64> {
        self.service_worker_runtime_for_existing_registration()
            .map_or_else(Vec::new, |runtime| {
                runtime.controlled_window_client_ids_for_version_for_devtools(
                    ServiceWorkerRegistrationId::from_u64_for_binding(registration_id),
                    ServiceWorkerVersionId::from_u64_for_binding(version_id),
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub fn set_service_worker_pause_on_start_for_devtools(&self, pause: bool) {
        self.inner
            .service_worker_runtime
            .set_pause_new_workers_on_start(pause);
    }

    #[cfg(feature = "devtools")]
    pub fn set_service_worker_related_pause_on_start_policies_for_devtools(
        &self,
        policies: Vec<(u64, u64, String, String)>,
    ) {
        self.inner
            .service_worker_runtime
            .set_related_pause_on_start_policies(policies);
    }

    #[cfg(feature = "devtools")]
    pub fn set_service_worker_pause_on_start_for_version_for_devtools(
        &self,
        version_id: u64,
        pause: bool,
    ) -> bool {
        self.service_worker_runtime_for_existing_registration()
            .is_some_and(|runtime| {
                runtime.set_pause_on_start_for_version_for_devtools(
                    ServiceWorkerVersionId::from_u64_for_binding(version_id),
                    pause,
                )
            })
    }

    pub fn service_worker_pause_on_start_for_devtools(&self) -> bool {
        self.inner
            .service_worker_runtime
            .pause_new_workers_on_start()
    }

    #[cfg(feature = "devtools")]
    pub fn set_service_worker_devtools_attached(&self, version_id: u64, attached: bool) {
        if let Some(runtime) = self.service_worker_runtime_for_existing_registration() {
            runtime.set_devtools_attached_for_version(
                ServiceWorkerVersionId::from_u64_for_binding(version_id),
                attached,
            );
        }
    }

    #[cfg(feature = "devtools")]
    pub fn run_service_worker_if_waiting_for_debugger_for_devtools(&self, version_id: u64) -> bool {
        self.service_worker_runtime_for_existing_registration()
            .is_some_and(|runtime| {
                runtime.devtools_run_if_waiting_for_debugger(
                    ServiceWorkerVersionId::from_u64_for_binding(version_id),
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub fn release_all_service_workers_waiting_for_debugger_for_devtools(&self) -> usize {
        self.service_worker_runtime_for_existing_registration()
            .map_or(0, |runtime| {
                runtime.devtools_release_all_workers_waiting_for_debugger()
            })
    }

    #[cfg(feature = "devtools")]
    pub fn deliver_push_message_for_devtools(
        &self,
        origin: &url::Url,
        registration_id: u64,
        data: Option<Vec<u8>>,
    ) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_deliver_push_message(
                    origin,
                    ServiceWorkerRegistrationId::from_u64_for_binding(registration_id),
                    data,
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub fn dispatch_sync_event_for_devtools(
        &self,
        origin: &url::Url,
        registration_id: u64,
        tag: String,
        last_chance: bool,
    ) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_dispatch_sync_event(
                    origin,
                    ServiceWorkerRegistrationId::from_u64_for_binding(registration_id),
                    tag,
                    last_chance,
                )
            })
    }

    #[cfg(feature = "devtools")]
    pub fn dispatch_periodic_sync_event_for_devtools(
        &self,
        origin: &url::Url,
        registration_id: u64,
        tag: String,
    ) -> Result<bool, String> {
        self.service_worker_runtime_for_existing_registration()
            .map_or(Ok(false), |runtime| {
                runtime.devtools_dispatch_periodic_sync_event(
                    origin,
                    ServiceWorkerRegistrationId::from_u64_for_binding(registration_id),
                    tag,
                )
            })
    }
}

#[cfg(test)]
mod owner_wake_retirement_tests {
    use super::*;

    #[test]
    fn deferred_worker_routes_are_bounded_without_service_initialization() {
        let context = RendererBrowserContextRuntime::new();
        let (peer_tx, _peer_rx) =
            crate::service_worker_runtime::service_worker_owner_wake_channel();
        context.add_service_worker_owner_wake_sender(peer_tx);
        for _ in 0..64 {
            let (sender, receiver) =
                crate::service_worker_runtime::service_worker_owner_wake_channel();
            context.add_service_worker_owner_wake_sender(sender);
            {
                let state = context.inner.service_worker_runtime.state.lock();
                let LazyServiceWorkerRuntimeState::Deferred {
                    owner_wake_senders, ..
                } = &*state
                else {
                    panic!("wake registration must not initialize worker services");
                };
                assert_eq!(
                    owner_wake_senders.len_for_test(),
                    2,
                    "only the peer and current renderer remain"
                );
            }
            drop(receiver);
        }
        let (closed, receiver) = crate::service_worker_runtime::service_worker_owner_wake_channel();
        drop(receiver);
        context.add_service_worker_owner_wake_sender(closed);
        let state = context.inner.service_worker_runtime.state.lock();
        let LazyServiceWorkerRuntimeState::Deferred {
            owner_wake_senders, ..
        } = &*state
        else {
            unreachable!();
        };
        assert_eq!(
            owner_wake_senders.len_for_test(),
            1,
            "closed admission must not reintroduce stale routes"
        );
    }
}

#[cfg(not(feature = "devtools"))]
impl LazyServiceWorkerRuntime {
    pub(super) fn force_update_on_page_load(&self) -> bool {
        false
    }
    pub(super) fn pause_new_workers_on_start(&self) -> bool {
        false
    }
}
