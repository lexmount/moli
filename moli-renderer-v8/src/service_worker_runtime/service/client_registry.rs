use super::super::state::PendingServiceWorkerClientGet;
use super::{
    registration_lookup::{
        controller_registration_for_client_locked, matching_registration_locked,
        service_worker_control_state_from_registration_active_version,
    },
    *,
};
use crate::service_worker_runtime::ServiceWorkerRequestDestination;
use crate::types::ServiceWorkerWindowSubscription;

type WindowClientQueryTarget = (
    crate::types::ServiceWorkerWindowClientTarget,
    crate::page_task_queue::RendererPageServiceWorkerTaskSender,
);

impl ServiceWorkerRuntimeService {
    /// The current environment ID, including replacement documents which kept
    /// the runtime's internal client ID but received a new public Client.id.
    pub(crate) fn client_exposed_id(&self, client_id: ServiceWorkerClientId) -> Option<String> {
        self.inner
            .state
            .lock()
            .live_clients
            .get(&client_id)
            .map(|client| client.exposed_id.clone())
    }
    #[cfg(test)]
    pub(crate) fn register_client(
        &self,
        document_url: Url,
        document_owner_identity: u64,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) -> ServiceWorkerClientId {
        let storage_key =
            ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
        self.register_client_with_storage_key(
            document_url,
            storage_key,
            ServiceWorkerClientFrameType::TopLevel,
            Some(
                crate::window_document_identity::WindowDocumentOwner::for_test(
                    document_owner_identity,
                ),
            ),
            completion_tx,
        )
    }

    #[cfg(test)]
    pub(crate) fn register_client_with_storage_key(
        &self,
        document_url: Url,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) -> ServiceWorkerClientId {
        let client_id = self.inner.client_id_allocator.allocate();
        let inserted = self.register_window_client_with_storage_key(
            client_id,
            document_url.into(),
            storage_key,
            frame_type,
            document_owner,
            ServiceWorkerClientEndpoint::Page(completion_tx),
            None,
        );
        debug_assert!(inserted, "new ServiceWorker client id must be unused");
        self.mark_client_execution_ready(client_id);
        client_id
    }

    pub(crate) fn register_allocated_client_with_storage_key(
        &self,
        client_id: ServiceWorkerClientId,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
        completion_tx: RendererPageServiceWorkerTaskSender,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> bool {
        if !self.register_window_client_with_storage_key(
            client_id,
            document,
            storage_key,
            frame_type,
            document_owner,
            ServiceWorkerClientEndpoint::Page(completion_tx),
            retained_window,
        ) {
            return false;
        }
        self.mark_client_execution_ready(client_id);
        true
    }

    pub(crate) fn register_reserved_client_with_storage_key(
        &self,
        document: impl Into<ServiceWorkerWindowClientDocument>,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
    ) -> ServiceWorkerClientId {
        self.register_reserved_client_with_storage_key_and_bypass(
            document.into(),
            storage_key,
            frame_type,
            document_owner,
            false,
        )
    }

    pub(crate) fn register_reserved_client_with_storage_key_bypassing_service_worker(
        &self,
        document: impl Into<ServiceWorkerWindowClientDocument>,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
    ) -> ServiceWorkerClientId {
        self.register_reserved_client_with_storage_key_and_bypass(
            document.into(),
            storage_key,
            frame_type,
            document_owner,
            true,
        )
    }

    fn register_reserved_client_with_storage_key_and_bypass(
        &self,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
        bypass_service_worker: bool,
    ) -> ServiceWorkerClientId {
        let client_id = self.inner.client_id_allocator.allocate();
        let inserted = self.register_window_client_with_storage_key(
            client_id,
            document,
            storage_key,
            frame_type,
            document_owner,
            ServiceWorkerClientEndpoint::ReservedPage {
                bypass_service_worker,
            },
            None,
        );
        debug_assert!(
            inserted,
            "new reserved ServiceWorker client id must be unused"
        );
        client_id
    }

    pub(crate) async fn controller_for_reserved_navigation(
        &self,
        client_id: ServiceWorkerClientId,
        request_url: &Url,
    ) -> Option<ServiceWorkerControlState> {
        if let Some(controller) = self.matching_controller_for_client(client_id) {
            return Some(controller);
        }
        let document_url = service_worker_current_url_for_creation_url(request_url);
        let (registration_id, activation) = {
            let mut state = self.inner.state.lock();
            let registration =
                registration_for_reserved_navigation_locked(&state, client_id, &document_url)?;
            let registration_id = registration.id;
            let activation = if registration.active_version_id.is_none() {
                let activating = state.versions.values().find(|version| {
                    version.registration_id == registration_id
                        && version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating
                        && !matches!(
                            version.running_state,
                            ServiceWorkerVersionRunningState::Stopped
                        )
                })?;
                let version_id = activating.id;
                Some(state.watch_page_load_activation(version_id))
            } else {
                None
            };
            (registration_id, activation)
        };
        if let Some(mut activation) = activation {
            activation.changed().await.ok()?;
        }

        // A successful activation publishes the active slot before waking
        // navigation. Recheck the reservation and scope before assigning it.
        let mut state = self.inner.state.lock();
        let registration =
            registration_for_reserved_navigation_locked(&state, client_id, &document_url)?;
        if registration.id != registration_id {
            return None;
        }
        let controller =
            service_worker_control_state_from_registration_active_version(&state, registration)?;
        if let Some(version_id) =
            assign_controller_for_new_client_locked(&mut state, client_id, registration_id)
        {
            publish_initial_controller_locked(&mut state, client_id, Some(version_id));
        }
        Some(controller)
    }

    pub(crate) fn register_worker_client_with_storage_key(
        &self,
        script_url: Url,
        storage_key: String,
        client_type: ServiceWorkerClientType,
        secure_context: bool,
        worker_tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    ) -> ServiceWorkerClientId {
        debug_assert!(matches!(
            client_type,
            ServiceWorkerClientType::DedicatedWorker | ServiceWorkerClientType::SharedWorker
        ));
        let client_id = self.inner.client_id_allocator.allocate();
        let current_script_url = service_worker_current_url_for_creation_url(&script_url);
        {
            let mut state = self.inner.state.lock();
            state.live_clients.insert(
                client_id,
                ServiceWorkerClient {
                    id: client_id,
                    exposed_id: service_worker_exposed_client_id(client_id),
                    creation_url: script_url,
                    document_url: current_script_url.clone(),
                    client_type,
                    frame_type: ServiceWorkerClientFrameType::None,
                    visibility_state: ServiceWorkerClientVisibilityState::Hidden,
                    storage_key: storage_key.clone(),
                    secure_context,
                    execution_ready: true,
                    discarded_or_frozen: false,
                    window_document: None,
                    window_subscription: None,
                    endpoint: ServiceWorkerClientEndpoint::Worker(worker_tx),
                    focused: false,
                },
            );
            if secure_context
                && let Some(registration_id) =
                    matching_registration_locked(&state, &current_script_url, &storage_key)
                        .map(|registration| registration.id)
                && let Some(version_id) =
                    assign_controller_for_new_client_locked(&mut state, client_id, registration_id)
            {
                state.record_target_version_updated(version_id);
            }
        }
        client_id
    }

    pub(crate) fn register_reserved_worker_client_with_storage_key(
        &self,
        script_url: Url,
        storage_key: String,
        client_type: ServiceWorkerClientType,
        secure_context: bool,
    ) -> ServiceWorkerClientId {
        debug_assert!(matches!(
            client_type,
            ServiceWorkerClientType::DedicatedWorker | ServiceWorkerClientType::SharedWorker
        ));
        let client_id = self.inner.client_id_allocator.allocate();
        let current_script_url = service_worker_current_url_for_creation_url(&script_url);
        {
            let mut state = self.inner.state.lock();
            state.live_clients.insert(
                client_id,
                ServiceWorkerClient {
                    id: client_id,
                    exposed_id: service_worker_exposed_client_id(client_id),
                    creation_url: script_url,
                    document_url: current_script_url,
                    client_type,
                    frame_type: ServiceWorkerClientFrameType::None,
                    visibility_state: ServiceWorkerClientVisibilityState::Hidden,
                    storage_key,
                    secure_context,
                    execution_ready: false,
                    discarded_or_frozen: false,
                    window_document: None,
                    window_subscription: None,
                    endpoint: ServiceWorkerClientEndpoint::PendingWorker,
                    focused: false,
                },
            );
        }
        client_id
    }

    /// The constructor only records the reservation. Dedicated and shared
    /// workers both prepare their controller during the asynchronous fetch.
    pub(super) async fn prepare_reserved_worker_controller(
        &self,
        client_id: ServiceWorkerClientId,
        script_url: &Url,
    ) {
        let storage_key = {
            let state = self.inner.state.lock();
            let Some(client) = state.live_clients.get(&client_id) else {
                return;
            };
            if !client.secure_context
                || !matches!(client.endpoint, ServiceWorkerClientEndpoint::PendingWorker)
            {
                return;
            }
            client.storage_key.clone()
        };
        self.prepare_client_registrations(script_url, &storage_key, None)
            .await;
        let progress = {
            let mut state = self.inner.state.lock();
            if !state.live_clients.get(&client_id).is_some_and(|client| {
                matches!(client.endpoint, ServiceWorkerClientEndpoint::PendingWorker)
                    && client.document_url == *script_url
            }) {
                return;
            }
            select_initial_controller_locked(
                self,
                &mut state,
                client_id,
                script_url,
                &storage_key,
                false,
            )
        };
        for step in progress {
            self.run_lifecycle_progress(step);
        }
        self.controller_for_reserved_navigation(client_id, script_url)
            .await;
    }

    pub(crate) fn register_reserved_worker_client_inheriting_controller_from_client(
        &self,
        script_url: Url,
        storage_key: String,
        client_type: ServiceWorkerClientType,
        secure_context: bool,
        parent_client_id: ServiceWorkerClientId,
    ) -> Option<ServiceWorkerClientId> {
        debug_assert!(matches!(
            client_type,
            ServiceWorkerClientType::DedicatedWorker | ServiceWorkerClientType::SharedWorker
        ));
        if script_url.scheme() != "blob" {
            return None;
        }
        let mut state = self.inner.state.lock();
        let parent_document_url = state
            .live_clients
            .get(&parent_client_id)
            .map(|client| client.document_url.clone())?;
        let inherited_registration_id = secure_context
            .then(|| {
                state
                    .registrations
                    .values()
                    .filter(|registration| !registration.pending_unregistration)
                    .filter(|registration| registration.active_version_id.is_some())
                    .filter(|registration| {
                        registration
                            .controlled_client_ids
                            .contains(&parent_client_id)
                    })
                    .filter(|registration| {
                        service_worker_registration_matches_url(
                            registration,
                            &parent_document_url,
                            &storage_key,
                        )
                    })
                    .max_by_key(|registration| registration.scope_url.as_str().len())
                    .map(|registration| registration.id)
            })
            .flatten();
        let client_id = self.inner.client_id_allocator.allocate();
        state.live_clients.insert(
            client_id,
            ServiceWorkerClient {
                id: client_id,
                exposed_id: service_worker_exposed_client_id(client_id),
                creation_url: script_url,
                document_url: parent_document_url,
                client_type,
                frame_type: ServiceWorkerClientFrameType::None,
                visibility_state: ServiceWorkerClientVisibilityState::Hidden,
                storage_key,
                secure_context,
                execution_ready: false,
                discarded_or_frozen: false,
                window_document: None,
                window_subscription: None,
                endpoint: ServiceWorkerClientEndpoint::PendingWorker,
                focused: false,
            },
        );
        let controlled_version_id = if let Some(registration_id) = inherited_registration_id
            && let Some(registration) = state.registrations.get_mut(&registration_id)
            && registration.controlled_client_ids.insert(client_id)
        {
            registration.active_version_id
        } else {
            None
        };
        if let Some(version_id) = controlled_version_id {
            state.record_target_version_updated(version_id);
        }
        Some(client_id)
    }

    /// Match a main worker request's current URL without promoting its reserved
    /// environment or allocating a second client when a redirect changes scope.
    pub(super) fn retarget_reserved_worker_client(
        &self,
        client_id: ServiceWorkerClientId,
        script_url: Url,
    ) -> bool {
        let current_url = service_worker_current_url_for_creation_url(&script_url);
        let progress = {
            let mut state = self.inner.state.lock();
            let Some(client) = state.live_clients.get(&client_id) else {
                return false;
            };
            if !matches!(client.endpoint, ServiceWorkerClientEndpoint::PendingWorker) {
                return false;
            }
            let storage_key = client.storage_key.clone();
            let secure_context = client.secure_context;
            let mut removed = Vec::new();
            for registration in state.registrations.values_mut() {
                if registration.controlled_client_ids.remove(&client_id) {
                    removed.push(registration.id);
                }
            }
            record_target_version_updates_for_registration_ids_locked(
                &mut state,
                removed.iter().copied(),
            );
            let client = state
                .live_clients
                .get_mut(&client_id)
                .expect("reserved worker remains live under the state lock");
            client.creation_url = script_url;
            client.document_url = current_url.clone();
            self.restore_stored_registrations_for_document_url_locked(
                &mut state,
                &current_url,
                &storage_key,
            );
            if secure_context
                && let Some(registration_id) =
                    matching_registration_locked(&state, &current_url, &storage_key)
                        .map(|registration| registration.id)
                && let Some(version_id) =
                    assign_controller_for_new_client_locked(&mut state, client_id, registration_id)
            {
                state.record_target_version_updated(version_id);
            }
            removed
                .into_iter()
                .flat_map(|id| {
                    if state
                        .registrations
                        .get(&id)
                        .is_some_and(|registration| registration.pending_unregistration)
                    {
                        self.unregistration_progress_for_registration_if_ready_locked(
                            &mut state, id,
                        )
                    } else {
                        self.activation_progress_for_registration_if_ready_locked(&mut state, id)
                    }
                })
                .collect::<Vec<_>>()
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
        true
    }

    /// The response URL becomes the worker's creation URL. Its controller is
    /// still the one selected for the main request, including a SW response
    /// whose URL lies outside that registration's scope.
    pub(crate) fn update_reserved_worker_client_creation_url(
        &self,
        client_id: ServiceWorkerClientId,
        script_url: Url,
    ) -> bool {
        let mut state = self.inner.state.lock();
        let Some(client) = state.live_clients.get_mut(&client_id) else {
            return false;
        };
        if !matches!(client.endpoint, ServiceWorkerClientEndpoint::PendingWorker) {
            return false;
        }
        client.creation_url = script_url;
        true
    }

    pub(crate) fn activate_reserved_worker_client(
        &self,
        client_id: ServiceWorkerClientId,
        worker_tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    ) -> bool {
        let pending_gets = {
            let mut state = self.inner.state.lock();
            let Some(client) = state.live_clients.get_mut(&client_id) else {
                return false;
            };
            if !matches!(client.endpoint, ServiceWorkerClientEndpoint::PendingWorker) {
                return false;
            }
            client.endpoint = ServiceWorkerClientEndpoint::Worker(worker_tx);
            state.mark_client_execution_ready(client_id)
        };
        self.resume_client_gets(pending_gets);
        true
    }

    fn register_window_client_with_storage_key(
        &self,
        client_id: ServiceWorkerClientId,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
        endpoint: ServiceWorkerClientEndpoint,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> bool {
        let current_document_url = service_worker_current_url_for_creation_url(&document.url);
        let bypass_service_worker = matches!(
            &endpoint,
            ServiceWorkerClientEndpoint::ReservedPage {
                bypass_service_worker: true
            }
        );
        let progress = {
            let mut state = self.inner.state.lock();
            if state.live_clients.contains_key(&client_id) {
                return false;
            }
            // Navigation has already prepared the controller candidates.
            // Merely attaching a Window (including about:blank) never opens storage.
            state.live_clients.insert(
                client_id,
                ServiceWorkerClient {
                    id: client_id,
                    exposed_id: service_worker_exposed_client_id(client_id),
                    creation_url: document.url,
                    document_url: current_document_url.clone(),
                    client_type: ServiceWorkerClientType::Window,
                    frame_type,
                    visibility_state: ServiceWorkerClientVisibilityState::Visible,
                    storage_key: storage_key.clone(),
                    secure_context: true,
                    execution_ready: false,
                    discarded_or_frozen: false,
                    window_document: document_owner.map(ServiceWorkerClientDocument::new),
                    window_subscription: retained_window,
                    endpoint,
                    focused: false,
                },
            );
            select_initial_controller_locked(
                self,
                &mut state,
                client_id,
                &current_document_url,
                &storage_key,
                document.controller_source,
                document.navigation_destination,
                bypass_service_worker,
            )
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
        true
    }

    fn mark_client_execution_ready(&self, client_id: ServiceWorkerClientId) {
        let pending_gets = self
            .inner
            .state
            .lock()
            .mark_client_execution_ready(client_id);
        self.resume_client_gets(pending_gets);
    }

    fn resume_client_gets(&self, pending_gets: Vec<PendingServiceWorkerClientGet>) {
        for get in pending_gets {
            // Revalidate the exposed id, storage key and exact requesting run
            // after the client commits or is discarded.
            self.enqueue_client_query(get.query, get.owner);
        }
    }

    pub(crate) fn unregister_client(&self, client_id: ServiceWorkerClientId) {
        let (progress, pending_gets) = {
            let mut state = self.inner.state.lock();
            state.live_clients.remove(&client_id);
            state.retire_ready_jobs(client_id);
            let pending_gets = state
                .pending_client_gets
                .remove(&client_id)
                .unwrap_or_default();
            let mut registration_ids = Vec::new();
            for registration in state.registrations.values_mut() {
                if registration.controlled_client_ids.remove(&client_id) {
                    registration_ids.push(registration.id);
                }
            }
            record_target_version_updates_for_registration_ids_locked(
                &mut state,
                registration_ids.iter().copied(),
            );
            let progress = registration_ids
                .into_iter()
                .flat_map(|registration_id| {
                    if state
                        .registrations
                        .get(&registration_id)
                        .is_some_and(|registration| registration.pending_unregistration)
                    {
                        self.unregistration_progress_for_registration_if_ready_locked(
                            &mut state,
                            registration_id,
                        )
                    } else {
                        self.activation_progress_for_registration_if_ready_locked(
                            &mut state,
                            registration_id,
                        )
                    }
                })
                .collect::<Vec<_>>();
            (progress, pending_gets)
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
        self.resume_client_gets(pending_gets);
    }

    pub(crate) fn update_client_document_with_storage_key(
        &self,
        client_id: ServiceWorkerClientId,
        document_url: Url,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
    ) -> bool {
        self.update_client_document_with_storage_key_internal(
            client_id,
            document_url.into(),
            storage_key,
            frame_type,
            document_owner,
            None,
            None,
        )
    }

    pub(crate) fn update_client_document_with_storage_key_and_completion_sender(
        &self,
        client_id: ServiceWorkerClientId,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
        completion_tx: RendererPageServiceWorkerTaskSender,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> bool {
        self.update_client_document_with_storage_key_internal(
            client_id,
            document,
            storage_key,
            frame_type,
            document_owner,
            Some(completion_tx),
            retained_window,
        )
    }

    fn update_client_document_with_storage_key_internal(
        &self,
        client_id: ServiceWorkerClientId,
        document: ServiceWorkerWindowClientDocument,
        storage_key: String,
        frame_type: ServiceWorkerClientFrameType,
        document_owner: Option<crate::window_document_identity::WindowDocumentOwner>,
        completion_tx: Option<RendererPageServiceWorkerTaskSender>,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> bool {
        let current_document_url = service_worker_current_url_for_creation_url(&document.url);
        let (progress, pending_gets) = {
            let mut state = self.inner.state.lock();
            let Some(client) = state.live_clients.get(&client_id) else {
                return false;
            };
            let bypass_service_worker = matches!(
                &client.endpoint,
                ServiceWorkerClientEndpoint::ReservedPage {
                    bypass_service_worker: true
                }
            );
            let document_changed = client.document_owner() != document_owner;
            let route_changed = completion_tx.as_ref().is_some_and(|current| {
                client
                    .endpoint
                    .page_task_sender()
                    .is_some_and(|sender| !sender.same_internal_route_as(current))
            });
            if document_changed || route_changed || client.storage_key != storage_key {
                state.retire_ready_jobs(client_id);
            }
            let mut registration_ids = Vec::new();
            for registration in state.registrations.values_mut() {
                if registration.controlled_client_ids.remove(&client_id) {
                    registration_ids.push(registration.id);
                }
            }
            record_target_version_updates_for_registration_ids_locked(
                &mut state,
                registration_ids.iter().copied(),
            );
            if let Some(client) = state.live_clients.get_mut(&client_id) {
                let subscription = retained_window.or_else(|| {
                    let subscription = client.window_subscription.as_ref()?;
                    (client.storage_key == storage_key
                        && Some(subscription.receiver.window)
                            == document_owner.map(|owner| owner.window_identity())
                        && completion_tx.as_ref().is_none_or(|sender| {
                            subscription.sender.same_internal_source_as(sender)
                        }))
                    .then(|| subscription.clone())
                });
                if !moli_url::same_origin(&client.document_url, &current_document_url) {
                    client.exposed_id = allocate_service_worker_exposed_client_id();
                }
                client.creation_url = document.url;
                client.document_url = current_document_url.clone();
                client.frame_type = frame_type;
                client.storage_key = storage_key.clone();
                if document_changed {
                    client.window_document = document_owner.map(ServiceWorkerClientDocument::new);
                }
                client.window_subscription = subscription;
                if let Some(completion_tx) = completion_tx {
                    client.endpoint = ServiceWorkerClientEndpoint::Page(completion_tx);
                }
            }
            let pending_gets = state.mark_client_execution_ready(client_id);
            let mut progress = select_initial_controller_locked(
                self,
                &mut state,
                client_id,
                &current_document_url,
                &storage_key,
                document.controller_source,
                document.navigation_destination,
                bypass_service_worker,
            );
            progress.extend(registration_ids.into_iter().flat_map(|registration_id| {
                if state
                    .registrations
                    .get(&registration_id)
                    .is_some_and(|registration| registration.pending_unregistration)
                {
                    self.unregistration_progress_for_registration_if_ready_locked(
                        &mut state,
                        registration_id,
                    )
                } else {
                    self.activation_progress_for_registration_if_ready_locked(
                        &mut state,
                        registration_id,
                    )
                }
            }));
            (progress, pending_gets)
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
        self.resume_client_gets(pending_gets);
        true
    }

    pub(crate) fn rebind_window_client_document(
        &self,
        client_id: ServiceWorkerClientId,
        previous: crate::window_document_identity::WindowDocumentOwner,
        current: crate::window_document_identity::WindowDocumentOwner,
        document_url: Url,
    ) -> bool {
        let mut state = self.inner.state.lock();
        let Some(client) = state.live_clients.get_mut(&client_id) else {
            return false;
        };
        let Some(document) = client.window_document.as_mut() else {
            return false;
        };
        if document.owner != previous || !previous.same_window(current) {
            return false;
        }
        document.owner = current;
        client.document_url = service_worker_current_url_for_creation_url(&document_url);
        true
    }

    pub(crate) fn window_subscription(
        &self,
        client_id: ServiceWorkerClientId,
        document_owner: crate::window_document_identity::WindowDocumentOwner,
    ) -> Option<Arc<ServiceWorkerWindowSubscription>> {
        let mut state = self.inner.state.lock();
        let client = state.live_clients.get_mut(&client_id)?;
        (client.document_owner() == Some(document_owner))
            .then(|| client.window_subscription())
            .flatten()
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn controlled_window_client_urls_for_version_for_devtools(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<String> {
        let state = self.inner.state.lock();
        let Some(registration) =
            service_worker_query_registration_locked(&state, registration_id, version_id)
        else {
            return Vec::new();
        };
        let mut urls = registration
            .controlled_client_ids
            .iter()
            .filter_map(|client_id| state.live_clients.get(client_id))
            .filter(|client| client.client_type == ServiceWorkerClientType::Window)
            .filter(|client| service_worker_client_is_exposed_to_clients_api(client))
            .filter(|client| service_worker_registration_matches_client(registration, client))
            .map(|client| service_worker_current_url_for_creation_url(&client.creation_url).into())
            .collect::<Vec<_>>();
        urls.sort();
        urls.dedup();
        urls
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn controlled_window_client_ids_for_version_for_devtools(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<u64> {
        let state = self.inner.state.lock();
        let Some(registration) =
            service_worker_query_registration_locked(&state, registration_id, version_id)
        else {
            return Vec::new();
        };
        let mut client_ids = registration
            .controlled_client_ids
            .iter()
            .filter_map(|client_id| state.live_clients.get(client_id))
            .filter(|client| client.client_type == ServiceWorkerClientType::Window)
            .filter(|client| service_worker_client_is_exposed_to_clients_api(client))
            .filter(|client| service_worker_registration_matches_client(registration, client))
            .map(|client| client.id.as_u64())
            .collect::<Vec<_>>();
        client_ids.sort_unstable();
        client_ids.dedup();
        client_ids
    }

    #[cfg(test)]
    pub(crate) fn query_clients(
        &self,
        query: &ServiceWorkerClientQuery,
    ) -> ServiceWorkerClientQueryResult {
        let state = self.inner.state.lock();
        service_worker_query_clients_locked(&state, query)
    }

    pub(super) fn query_clients_with_window_targets(
        &self,
        query: &ServiceWorkerClientQuery,
        run: &RendererServiceWorkerRunIdentity,
    ) -> Option<(ServiceWorkerClientQueryResult, Vec<WindowClientQueryTarget>)> {
        let mut state = self.inner.state.lock();
        let version = state.versions.get(&query.version_id)?;
        if version.run != *run
            || matches!(
                version.running_state,
                ServiceWorkerVersionRunningState::Stopped
            )
        {
            return None;
        }
        if let ServiceWorkerClientQueryKind::Get { exposed_client_id } = &query.kind
            && let Some(registration) = service_worker_query_registration_locked(
                &state,
                query.registration_id,
                query.version_id,
            )
            && let Some(client) = state.live_clients.values().find(|client| {
                client.exposed_id == *exposed_client_id
                    && !client.execution_ready
                    && !client.discarded_or_frozen
                    && service_worker_registration_can_see_client(registration, client)
            })
        {
            let client_id = client.id;
            state
                .pending_client_gets
                .entry(client_id)
                .or_default()
                .push(PendingServiceWorkerClientGet {
                    query: query.clone(),
                    owner: ServiceWorkerRunOwner::new(query.version_id, run.clone()),
                });
            return None;
        }
        let mut result = service_worker_query_clients_locked(&state, query);
        let mut targets = Vec::new();
        result.clients.retain(|snapshot| {
            if snapshot.client_type != ServiceWorkerClientType::Window {
                return true;
            }
            let Some(client) = state.live_clients.get(&snapshot.id) else {
                return false;
            };
            let Some(target) = client.window_completion_target() else {
                return false;
            };
            let Some(sender) = client.endpoint.page_task_sender() else {
                return false;
            };
            targets.push((target, sender));
            true
        });
        Some((result, targets))
    }
}

fn service_worker_query_clients_locked(
    state: &ServiceWorkerRuntimeState,
    query: &ServiceWorkerClientQuery,
) -> ServiceWorkerClientQueryResult {
    let clients = match &query.kind {
        ServiceWorkerClientQueryKind::Get { exposed_client_id } => {
            service_worker_get_client_locked(
                state,
                query.registration_id,
                query.version_id,
                exposed_client_id,
            )
            .into_iter()
            .collect()
        }
        ServiceWorkerClientQueryKind::MatchAll { options } => {
            service_worker_match_all_clients_locked(
                state,
                query.registration_id,
                query.version_id,
                *options,
            )
        }
    };
    ServiceWorkerClientQueryResult {
        request_id: query.request_id,
        clients,
    }
}

fn registration_for_reserved_navigation_locked<'a>(
    state: &'a ServiceWorkerRuntimeState,
    client_id: ServiceWorkerClientId,
    document_url: &Url,
) -> Option<&'a ServiceWorkerRegistration> {
    let client = state.live_clients.get(&client_id)?;
    if client.document_url != *document_url
        || !matches!(
            client.endpoint,
            ServiceWorkerClientEndpoint::ReservedPage {
                bypass_service_worker: false
            } | ServiceWorkerClientEndpoint::PendingWorker
        )
    {
        return None;
    }
    matching_registration_locked(state, document_url, &client.storage_key)
}

fn select_initial_controller_locked(
    service: &ServiceWorkerRuntimeService,
    state: &mut ServiceWorkerRuntimeState,
    client_id: ServiceWorkerClientId,
    document_url: &Url,
    storage_key: &str,
    controller_source: Option<ServiceWorkerClientId>,
    destination: moli_fetch::NavigationRequestDestination,
    bypass_service_worker: bool,
) -> Vec<LifecycleProgress> {
    let (progress, version_id) = if bypass_service_worker {
        (Vec::new(), None)
    } else if let Some(source_id) = controller_source {
        (
            Vec::new(),
            inherit_window_client_controller_locked(state, client_id, storage_key, source_id),
        )
    } else if !ServiceWorkerRequestDestination::from(destination).bypasses_service_worker()
        && let Some(registration) = matching_registration_locked(state, document_url, storage_key)
    {
        let registration_id = registration.id;
        let has_installed_script = registration
            .waiting_version_id
            .and_then(|id| state.versions.get(&id))
            .is_some_and(|version| version.main_script_resource.is_some());
        let progress = if has_installed_script {
            // A persisted installation can be restored before it ever activated.
            service.activation_progress_for_registration_if_ready_locked(state, registration_id)
        } else {
            Vec::new()
        };
        let version = assign_controller_for_new_client_locked(state, client_id, registration_id);
        (progress, version)
    } else {
        (Vec::new(), None)
    };
    publish_initial_controller_locked(state, client_id, version_id);
    progress
}

fn publish_initial_controller_locked(
    state: &mut ServiceWorkerRuntimeState,
    client_id: ServiceWorkerClientId,
    version_id: Option<ServiceWorkerVersionId>,
) {
    let Some(version_id) = version_id else {
        if let Some(window) = state
            .live_clients
            .get(&client_id)
            .and_then(|client| client.window_subscription.as_ref())
        {
            window.receiver.set_pending_controller(None);
        }
        return;
    };
    state.record_target_version_updated(version_id);
    if let Some(window) = state.window_subscription_for_client(client_id)
        && let Some(version) = state.versions.get(&version_id)
    {
        let registration_id = version.registration_id;
        let snapshot = service_worker_version_snapshot(Some(version)).unwrap();
        window
            .receiver
            .set_pending_controller(Some(state.export_worker(
                registration_id,
                snapshot,
                &window,
            )));
    }
}

fn active_controller_snapshot_locked(
    state: &ServiceWorkerRuntimeState,
    registration: &ServiceWorkerRegistration,
) -> Option<ServiceWorkerVersionSnapshot> {
    let version = state.versions.get(&registration.active_version_id?);
    service_worker_version_snapshot(version)
}

pub(super) fn publish_controller_change_for_controlled_clients_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
) {
    let Some(registration) = state.registrations.get(&registration_id) else {
        return;
    };
    let controller = active_controller_snapshot_locked(state, registration);
    let client_ids = registration
        .controlled_client_ids
        .iter()
        .copied()
        .collect::<Vec<_>>();
    publish_controller_change_to_clients_locked(state, registration_id, client_ids, controller);
}

fn publish_controller_change_to_clients_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
    client_ids: Vec<ServiceWorkerClientId>,
    controller: Option<ServiceWorkerVersionSnapshot>,
) {
    for id in client_ids {
        let info = state.window_subscription_for_client(id).and_then(|window| {
            controller
                .as_ref()
                .map(|snapshot| state.export_worker(registration_id, snapshot.clone(), &window))
        });
        if let Some(client) = state.live_clients.get(&id) {
            client.send_controller_change(info);
        }
    }
}

pub(super) fn claim_live_scope_clients_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
) -> Vec<ServiceWorkerRegistrationId> {
    let Some(registration) = state.registrations.get(&registration_id) else {
        return Vec::new();
    };
    let claimed_client_ids = state
        .live_clients
        .values()
        .filter(|client| {
            service_worker_client_is_claimable_by_registration(state, client, registration_id)
        })
        .map(|client| client.id)
        .collect::<HashSet<_>>();
    if claimed_client_ids.is_empty() {
        return Vec::new();
    }
    let controller = active_controller_snapshot_locked(state, registration);
    let new_controllee_ids = claimed_client_ids
        .difference(&registration.controlled_client_ids)
        .copied()
        .collect::<Vec<_>>();
    let mut changed_registration_ids = HashSet::new();
    for registration in state.registrations.values_mut() {
        if registration.id == registration_id {
            continue;
        }
        for client_id in &claimed_client_ids {
            if registration.controlled_client_ids.remove(client_id) {
                changed_registration_ids.insert(registration.id);
            }
        }
    }
    record_target_version_updates_for_registration_ids_locked(
        state,
        changed_registration_ids.iter().copied(),
    );
    let Some(registration) = state.registrations.get_mut(&registration_id) else {
        return changed_registration_ids.into_iter().collect();
    };
    let target_active_version_id = registration.active_version_id;
    let mut target_controlled_changed = false;
    for client_id in claimed_client_ids {
        target_controlled_changed =
            registration.controlled_client_ids.insert(client_id) || target_controlled_changed;
    }
    if target_controlled_changed && let Some(version_id) = target_active_version_id {
        state.record_target_version_updated(version_id);
    }
    publish_controller_change_to_clients_locked(
        state,
        registration_id,
        new_controllee_ids,
        controller,
    );
    changed_registration_ids.into_iter().collect()
}

fn record_target_version_updates_for_registration_ids_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_ids: impl IntoIterator<Item = ServiceWorkerRegistrationId>,
) {
    let version_ids = registration_ids
        .into_iter()
        .filter_map(|registration_id| {
            state
                .registrations
                .get(&registration_id)
                .and_then(|registration| registration.active_version_id)
        })
        .collect::<Vec<_>>();
    record_target_version_updates_locked(state, version_ids);
}

fn record_target_version_updates_locked(
    state: &mut ServiceWorkerRuntimeState,
    version_ids: impl IntoIterator<Item = ServiceWorkerVersionId>,
) {
    let mut seen_version_ids = HashSet::new();
    for version_id in version_ids {
        if seen_version_ids.insert(version_id) {
            state.record_target_version_updated(version_id);
        }
    }
}

fn inherit_window_client_controller_locked(
    state: &mut ServiceWorkerRuntimeState,
    client_id: ServiceWorkerClientId,
    storage_key: &str,
    source_id: ServiceWorkerClientId,
) -> Option<ServiceWorkerVersionId> {
    let source = state.live_clients.get(&source_id)?;
    if source.storage_key != storage_key
        || moli_storage_key::serialized_storage_key_has_opaque_origin(storage_key)
        || !source.secure_context
        || !source.execution_ready
        || source.discarded_or_frozen
    {
        return None;
    }
    let registration_id = controller_registration_for_client_locked(state, source)?.id;
    // The local document keeps its creation URL for Client.url. Its
    // inherited controller is matched using the parent's effective URL.
    let scope_match_url = source.document_url.clone();
    state.live_clients.get_mut(&client_id)?.document_url = scope_match_url;
    assign_controller_for_new_client_locked(state, client_id, registration_id)
}

fn service_worker_client_is_claimable_by_registration(
    state: &ServiceWorkerRuntimeState,
    client: &ServiceWorkerClient,
    registration_id: ServiceWorkerRegistrationId,
) -> bool {
    client.execution_ready
        && !client.discarded_or_frozen
        && client.secure_context
        && service_worker_matching_registration_id_for_client(state, client)
            == Some(registration_id)
}

fn service_worker_matching_registration_id_for_client(
    state: &ServiceWorkerRuntimeState,
    client: &ServiceWorkerClient,
) -> Option<ServiceWorkerRegistrationId> {
    state
        .registrations
        .values()
        .filter(|registration| !registration.pending_unregistration)
        .filter(|registration| service_worker_registration_matches_client(registration, client))
        .max_by_key(|registration| registration.scope_url.as_str().len())
        .map(|registration| registration.id)
}

fn service_worker_get_client_locked(
    state: &ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
    version_id: ServiceWorkerVersionId,
    exposed_client_id: &str,
) -> Option<ServiceWorkerClientSnapshot> {
    let registration =
        service_worker_query_registration_locked(state, registration_id, version_id)?;
    let client = state
        .live_clients
        .values()
        .find(|client| client.exposed_id == exposed_client_id)?;
    if !service_worker_client_is_exposed_to_clients_api(client) {
        return None;
    }
    if !service_worker_registration_can_see_client(registration, client) {
        return None;
    }
    Some(service_worker_client_snapshot_with_controlled(
        client,
        registration.active_version_id == Some(version_id)
            && registration.controlled_client_ids.contains(&client.id),
    ))
}

fn service_worker_match_all_clients_locked(
    state: &ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
    version_id: ServiceWorkerVersionId,
    options: ServiceWorkerClientQueryOptions,
) -> Vec<ServiceWorkerClientSnapshot> {
    let Some(registration) =
        service_worker_query_registration_locked(state, registration_id, version_id)
    else {
        return Vec::new();
    };
    let mut clients = state
        .live_clients
        .values()
        .filter_map(|client| {
            service_worker_client_visible_to_query(
                registration,
                version_id,
                client.id,
                client,
                options.include_uncontrolled,
                options.client_type,
            )
        })
        .collect::<Vec<_>>();
    service_worker_sort_client_snapshots(&mut clients);
    clients
}

fn service_worker_query_registration_locked(
    state: &ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
    version_id: ServiceWorkerVersionId,
) -> Option<&ServiceWorkerRegistration> {
    let version = state.versions.get(&version_id)?;
    if version.registration_id != registration_id {
        return None;
    }
    // Clients queries are also available during evaluation and installation,
    // and while a live worker's registration is being unregistered.
    state.registrations.get(&registration_id)
}

fn service_worker_client_visible_to_query(
    registration: &ServiceWorkerRegistration,
    version_id: ServiceWorkerVersionId,
    client_id: ServiceWorkerClientId,
    client: &ServiceWorkerClient,
    include_uncontrolled: bool,
    query_type: ServiceWorkerClientQueryType,
) -> Option<ServiceWorkerClientSnapshot> {
    if !service_worker_client_type_matches_query(client.client_type, query_type) {
        return None;
    }
    // The storage key includes the origin, including inherited origins whose
    // creation URLs (such as about:blank) do not identify that origin.
    if registration.storage_key != client.storage_key {
        return None;
    }
    if !service_worker_client_is_exposed_to_clients_api(client) || !client.secure_context {
        return None;
    }
    let controlled = registration.active_version_id == Some(version_id)
        && registration.controlled_client_ids.contains(&client_id);
    if !include_uncontrolled && !controlled {
        return None;
    }
    Some(service_worker_client_snapshot_with_controlled(
        client, controlled,
    ))
}

fn service_worker_client_type_matches_query(
    client_type: ServiceWorkerClientType,
    query_type: ServiceWorkerClientQueryType,
) -> bool {
    match query_type {
        ServiceWorkerClientQueryType::All => true,
        ServiceWorkerClientQueryType::Window => client_type == ServiceWorkerClientType::Window,
        ServiceWorkerClientQueryType::Worker => {
            client_type == ServiceWorkerClientType::DedicatedWorker
        }
        ServiceWorkerClientQueryType::SharedWorker => {
            client_type == ServiceWorkerClientType::SharedWorker
        }
    }
}

pub(super) fn service_worker_client_snapshot(
    registration: &ServiceWorkerRegistration,
    client: &ServiceWorkerClient,
) -> ServiceWorkerClientSnapshot {
    service_worker_client_snapshot_with_controlled(
        client,
        registration.controlled_client_ids.contains(&client.id),
    )
}

pub(super) fn service_worker_client_snapshot_with_controlled(
    client: &ServiceWorkerClient,
    controlled: bool,
) -> ServiceWorkerClientSnapshot {
    ServiceWorkerClientSnapshot {
        id: client.id,
        exposed_id: client.exposed_id.clone(),
        url: client.creation_url.clone(),
        client_type: client.client_type,
        frame_type: client.frame_type,
        visibility_state: client.visibility_state,
        controlled,
        focused: client.focused,
        ancestor_origins: Vec::new(),
    }
}

fn service_worker_client_is_exposed_to_clients_api(client: &ServiceWorkerClient) -> bool {
    client.execution_ready && !client.discarded_or_frozen
}

fn service_worker_sort_client_snapshots(clients: &mut [ServiceWorkerClientSnapshot]) {
    clients.sort_by(|left, right| {
        let left_is_window = left.client_type == ServiceWorkerClientType::Window;
        let right_is_window = right.client_type == ServiceWorkerClientType::Window;
        right_is_window
            .cmp(&left_is_window)
            .then_with(|| right.focused.cmp(&left.focused))
            .then_with(|| left.id.as_u64().cmp(&right.id.as_u64()))
    });
}
