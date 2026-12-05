use crate::service_worker_request_ids::{
    ServiceWorkerReadyRequestId, ServiceWorkerRegistrationRequestId,
};
use crate::types::{
    ServiceWorkerRegistrationCompletion, ServiceWorkerRegistrationResult,
    ServiceWorkerWindowSubscription,
};
use crate::window_document_identity::WindowDocumentOwner;

use super::*;

impl ServiceWorkerRuntimeService {
    pub(crate) fn watch_registration_from_worker_client(
        &self,
        scope_url: &Url,
        storage_key: &str,
        completion_tx: &tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    ) {
        let mut state = self.inner.state.lock();
        watch_registration_from_worker_client_locked(
            &mut state,
            scope_url,
            storage_key,
            completion_tx,
        );
    }

    pub(crate) fn watch_registration_in_worker(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: &ServiceWorkerRunOwner,
        completion_tx: &tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    ) -> Option<ServiceWorkerRegistrationSnapshot> {
        let mut state = self.inner.state.lock();
        let version = state.versions.get(&owner.version_id())?;
        if version.registration_id != registration_id
            || version.run != owner.cloned_run_identity()
            || matches!(
                version.running_state,
                ServiceWorkerVersionRunningState::Stopped
            )
        {
            return None;
        }
        let registration = state.registrations.get(&registration_id)?;
        let snapshot = service_worker_registration_snapshot_for_worker(&state, registration);
        // Subscribe atomically with the initial snapshot, before the worker
        // thread starts. The weak route cannot retain a retired worker loop.
        state
            .worker_lifecycle_watchers
            .retain(|_, watcher| watcher.completion_tx.strong_count() > 0);
        state.worker_lifecycle_watchers.insert(
            owner.version_id(),
            super::super::state::ServiceWorkerWorkerLifecycleWatcher {
                owner: owner.clone(),
                completion_tx: completion_tx.downgrade(),
            },
        );
        Some(snapshot)
    }

    #[cfg(test)]
    pub(crate) fn watch_ready_registration(
        &self,
        document_url: Url,
        request_id: ServiceWorkerReadyRequestId,
        document_owner_identity: u64,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) -> bool {
        let storage_key =
            ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
        self.watch_ready_registration_with_storage_key(
            document_url,
            storage_key,
            None,
            request_id,
            crate::window_document_identity::WindowDocumentOwner::for_test(document_owner_identity),
            completion_tx,
        )
    }

    pub(crate) fn watch_ready_registration_with_storage_key(
        &self,
        document_url: Url,
        storage_key: String,
        client_id: Option<ServiceWorkerClientId>,
        request_id: ServiceWorkerReadyRequestId,
        document_owner: crate::window_document_identity::WindowDocumentOwner,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) -> bool {
        let current_document_url = service_worker_current_url_for_creation_url(&document_url);
        let mut state = self.inner.state.lock();
        let subscription =
            client_id.and_then(|client_id| state.document_subscription(client_id, &completion_tx));
        self.restore_stored_registrations_for_document_url_locked(
            &mut state,
            &current_document_url,
            &storage_key,
        );
        let active_registration_id = state
            .registrations
            .values()
            .filter(|registration| !registration.pending_unregistration)
            .filter(|registration| registration.active_version_id.is_some())
            .filter(|registration| {
                service_worker_registration_matches_url(
                    registration,
                    &current_document_url,
                    &storage_key,
                )
            })
            .max_by_key(|registration| registration.scope_url.as_str().len())
            .map(|registration| registration.id);
        if let Some(registration_id) = active_registration_id
            && let Some(registration) = state.registrations.get(&registration_id)
        {
            let snapshot = service_worker_registration_snapshot(&state, registration);
            ServiceWorkerReadyJob {
                request_id,
                document_owner,
                completion_tx,
                registration_id,
                subscription,
            }
            .publish_locked(&mut state, snapshot);
            return true;
        }
        let Some(registration_id) = state
            .registrations
            .values()
            .filter(|registration| !registration.pending_unregistration)
            .filter(|registration| {
                service_worker_registration_matches_url(
                    registration,
                    &current_document_url,
                    &storage_key,
                )
            })
            .max_by_key(|registration| registration.scope_url.as_str().len())
            .map(|registration| registration.id)
        else {
            return false;
        };
        if !state.registrations.contains_key(&registration_id) {
            return false;
        }
        let ready_job = ServiceWorkerReadyJob {
            request_id,
            document_owner,
            completion_tx,
            registration_id,
            subscription,
        };
        state.pending_ready_jobs.push(ready_job);
        true
    }

    #[cfg(test)]
    pub(super) fn watch_registration_lifecycle(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        client_id: ServiceWorkerClientId,
    ) {
        self.inner
            .state
            .lock()
            .observe_registration_for_window_client(registration_id, client_id);
    }

    pub(crate) fn queue_registration_lookup(
        &self,
        document_url: &Url,
        storage_key: &str,
        client_url: Option<&Url>,
        observer: &Arc<ServiceWorkerWindowSubscription>,
        request_id: ServiceWorkerRegistrationRequestId,
        document_owner: WindowDocumentOwner,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) {
        let current_url =
            service_worker_current_url_for_creation_url(client_url.unwrap_or(document_url));
        let mut state = self.inner.state.lock();
        let result = if client_url.is_some() {
            self.restore_stored_registrations_for_document_url_locked(
                &mut state,
                &current_url,
                storage_key,
            );
            let snapshot = matching_registration_snapshot_locked(&state, &current_url, storage_key);
            ServiceWorkerRegistrationResult::Matching(
                snapshot
                    .map(|snapshot| state.export_registration(Arc::new(snapshot), Some(observer))),
            )
        } else {
            self.restore_stored_registrations_for_storage_key_locked(
                &mut state,
                &current_url,
                storage_key,
            );
            let snapshots = registration_snapshots_for_storage_key_locked(&state, storage_key);
            ServiceWorkerRegistrationResult::All(
                snapshots
                    .into_iter()
                    .map(|snapshot| state.export_registration(Arc::new(snapshot), Some(observer)))
                    .collect(),
            )
        };
        let _ =
            completion_tx.send_service_worker_registration(ServiceWorkerRegistrationCompletion {
                request_id,
                document_owner,
                result,
            });
    }

    pub(crate) fn navigation_preload_state_for_scope(
        &self,
        scope_url: &Url,
    ) -> Option<ServiceWorkerNavigationPreloadState> {
        let state = self.inner.state.lock();
        state
            .registrations
            .values()
            .find(|registration| {
                registration.scope_url == *scope_url && !registration.pending_unregistration
            })
            .map(|registration| registration.navigation_preload_state.clone())
    }

    pub(crate) fn set_navigation_preload_enabled_for_scope(
        &self,
        scope_url: &Url,
        enabled: bool,
    ) -> Result<(), ServiceWorkerNavigationPreloadStateError> {
        self.update_navigation_preload_state_for_scope(scope_url, |state| {
            state.enabled = enabled;
        })
    }

    pub(crate) fn set_navigation_preload_header_value_for_scope(
        &self,
        scope_url: &Url,
        header_value: String,
    ) -> Result<(), ServiceWorkerNavigationPreloadStateError> {
        self.update_navigation_preload_state_for_scope(scope_url, |state| {
            state.header_value = header_value;
        })
    }

    fn update_navigation_preload_state_for_scope(
        &self,
        scope_url: &Url,
        update: impl FnOnce(&mut ServiceWorkerNavigationPreloadState),
    ) -> Result<(), ServiceWorkerNavigationPreloadStateError> {
        let mut state = self.inner.state.lock();
        let Some(registration_id) = state
            .registrations
            .values()
            .find(|registration| {
                registration.scope_url == *scope_url && !registration.pending_unregistration
            })
            .map(|registration| registration.id)
        else {
            return Err(ServiceWorkerNavigationPreloadStateError::InvalidState);
        };
        let Some(version_id) = state
            .registrations
            .get(&registration_id)
            .and_then(|registration| registration.active_version_id)
        else {
            return Err(ServiceWorkerNavigationPreloadStateError::InvalidState);
        };
        let previous_state = {
            let Some(registration) = state.registrations.get_mut(&registration_id) else {
                return Err(ServiceWorkerNavigationPreloadStateError::InvalidState);
            };
            let previous_state = registration.navigation_preload_state.clone();
            update(&mut registration.navigation_preload_state);
            previous_state
        };
        if self
            .store_registration_resources_locked(&state, registration_id, version_id)
            .is_ok()
        {
            return Ok(());
        }
        if let Some(registration) = state.registrations.get_mut(&registration_id) {
            registration.navigation_preload_state = previous_state;
        }
        Err(ServiceWorkerNavigationPreloadStateError::StorageFailure)
    }

    #[cfg(test)]
    pub(crate) fn matching_registration_for_client(
        &self,
        client_url: &Url,
    ) -> Option<ServiceWorkerRegistrationSnapshot> {
        let storage_key = ServiceWorkerRegistrationKey::first_party_storage_key_for_url(client_url);
        self.matching_registration_for_client_with_storage_key(client_url, &storage_key)
    }

    pub(crate) fn matching_registration_for_client_with_storage_key(
        &self,
        client_url: &Url,
        storage_key: &str,
    ) -> Option<ServiceWorkerRegistrationSnapshot> {
        let current_client_url = service_worker_current_url_for_creation_url(client_url);
        let mut state = self.inner.state.lock();
        self.restore_stored_registrations_for_document_url_locked(
            &mut state,
            &current_client_url,
            storage_key,
        );
        matching_registration_snapshot_locked(&state, &current_client_url, storage_key)
    }

    #[cfg(test)]
    pub(crate) fn all_registrations(
        &self,
        document_url: &Url,
    ) -> Vec<ServiceWorkerRegistrationSnapshot> {
        let storage_key =
            ServiceWorkerRegistrationKey::first_party_storage_key_for_url(document_url);
        self.all_registrations_with_storage_key(document_url, &storage_key)
    }

    pub(crate) fn all_registrations_with_storage_key(
        &self,
        document_url: &Url,
        storage_key: &str,
    ) -> Vec<ServiceWorkerRegistrationSnapshot> {
        let current_document_url = service_worker_current_url_for_creation_url(document_url);
        let mut state = self.inner.state.lock();
        self.restore_stored_registrations_for_storage_key_locked(
            &mut state,
            &current_document_url,
            storage_key,
        );
        registration_snapshots_for_storage_key_locked(&state, storage_key)
    }

    pub(crate) fn matching_controller_for_client(
        &self,
        client_id: ServiceWorkerClientId,
    ) -> Option<ServiceWorkerControlState> {
        let state = self.inner.state.lock();
        let client = state.live_clients.get(&client_id)?;
        let registration = controller_registration_for_client_locked(&state, client)?;
        service_worker_control_state_from_registration_active_version(&state, registration)
    }

    pub(crate) fn observe_controller_for_worker_client(
        &self,
        client_id: ServiceWorkerClientId,
        completion_tx: &tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    ) -> Option<ServiceWorkerControlState> {
        let mut state = self.inner.state.lock();
        let client = state.live_clients.get(&client_id)?;
        let registration = controller_registration_for_client_locked(&state, client)?;
        let controller =
            service_worker_control_state_from_registration_active_version(&state, registration)?;
        let scope_url = registration.scope_url.clone();
        let storage_key = registration.storage_key.clone();
        // Keep the subscription and snapshot in one transaction so activation
        // cannot finish between observing the controller and watching its state.
        watch_registration_from_worker_client_locked(
            &mut state,
            &scope_url,
            &storage_key,
            completion_tx,
        );
        Some(controller)
    }

    pub(crate) fn matching_controller_for_client_fetch(
        &self,
        client_id: ServiceWorkerClientId,
        _request_url: &Url,
    ) -> Option<ServiceWorkerControlState> {
        self.matching_controller_for_client(client_id)
    }

    #[cfg(test)]
    pub(crate) fn matching_controller_for_document(
        &self,
        document_url: &Url,
    ) -> Option<ServiceWorkerControlState> {
        let current_document_url = service_worker_current_url_for_creation_url(document_url);
        let client_id = {
            let state = self.inner.state.lock();
            state
                .live_clients
                .values()
                .find(|client| client.document_url == current_document_url)
                .map(|client| client.id)
        }?;
        self.matching_controller_for_client(client_id)
    }

    #[cfg(test)]
    pub(crate) fn matching_controller_for_fetch(
        &self,
        document_url: &Url,
        request_url: &Url,
    ) -> Option<ServiceWorkerControlState> {
        let current_document_url = service_worker_current_url_for_creation_url(document_url);
        let client_id = {
            let state = self.inner.state.lock();
            state
                .live_clients
                .values()
                .find(|client| client.document_url == current_document_url)
                .map(|client| client.id)
        }?;
        self.matching_controller_for_client_fetch(client_id, request_url)
    }
}

fn matching_registration_snapshot_locked(
    state: &ServiceWorkerRuntimeState,
    client_url: &Url,
    storage_key: &str,
) -> Option<ServiceWorkerRegistrationSnapshot> {
    state
        .registrations
        .values()
        .filter(|registration| !registration.pending_unregistration)
        .filter(|registration| {
            service_worker_registration_matches_url(registration, client_url, storage_key)
        })
        .max_by_key(|registration| registration.scope_url.as_str().len())
        .map(|registration| service_worker_registration_snapshot(state, registration))
}

fn registration_snapshots_for_storage_key_locked(
    state: &ServiceWorkerRuntimeState,
    storage_key: &str,
) -> Vec<ServiceWorkerRegistrationSnapshot> {
    let mut registrations = state
        .registrations
        .values()
        .filter(|registration| {
            !registration.pending_unregistration && registration.storage_key == storage_key
        })
        .collect::<Vec<_>>();
    registrations.sort_by_key(|registration| registration.registration_order);
    registrations
        .into_iter()
        .map(|registration| service_worker_registration_snapshot(state, registration))
        .collect()
}

pub(super) fn controller_registration_for_client_locked<'a>(
    state: &'a ServiceWorkerRuntimeState,
    client: &ServiceWorkerClient,
) -> Option<&'a ServiceWorkerRegistration> {
    state
        .registrations
        .values()
        .filter(|registration| registration.active_version_id.is_some())
        .filter(|registration| registration.controlled_client_ids.contains(&client.id))
        .filter(|registration| service_worker_registration_matches_client(registration, client))
        .max_by_key(|registration| registration.scope_url.as_str().len())
}

fn watch_registration_from_worker_client_locked(
    state: &mut ServiceWorkerRuntimeState,
    scope_url: &Url,
    storage_key: &str,
    completion_tx: &tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
) {
    state
        .worker_client_lifecycle_watchers
        .retain(|watcher| watcher.completion_tx.strong_count() > 0);
    if state
        .worker_client_lifecycle_watchers
        .iter()
        .any(|watcher| {
            watcher.scope_url == *scope_url
                && watcher.storage_key == storage_key
                && watcher
                    .completion_tx
                    .upgrade()
                    .is_some_and(|sender| sender.same_channel(completion_tx))
        })
    {
        return;
    }
    state.worker_client_lifecycle_watchers.push(
        super::super::state::ServiceWorkerWorkerClientLifecycleWatcher {
            scope_url: scope_url.clone(),
            storage_key: storage_key.to_owned(),
            completion_tx: completion_tx.downgrade(),
        },
    );
}

fn service_worker_control_state_from_registration_active_version(
    state: &ServiceWorkerRuntimeState,
    registration: &ServiceWorkerRegistration,
) -> Option<ServiceWorkerControlState> {
    let active_version_id = registration.active_version_id?;
    let active_version = state.versions.get(&active_version_id)?;
    Some(ServiceWorkerControlState::new(
        registration.id,
        Some(active_version_id),
        active_version.lifecycle_state.as_str(),
        active_version.script_url.clone(),
        registration.scope_url.clone(),
    ))
}

pub(super) fn active_registration_id_for_scope_locked(
    state: &ServiceWorkerRuntimeState,
    scope_url: &Url,
) -> Option<ServiceWorkerRegistrationId> {
    let registration = state.registrations.values().find(|registration| {
        registration.scope_url == *scope_url
            && !registration.pending_unregistration
            && registration.active_version_id.is_some()
    })?;
    let version = state.versions.get(&registration.active_version_id?)?;
    if !matches!(
        version.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activating
            | ServiceWorkerVersionLifecycleState::Activated
    ) {
        return None;
    }
    Some(registration.id)
}

pub(super) fn select_controller_for_new_client_locked(
    state: &mut ServiceWorkerRuntimeState,
    client_id: ServiceWorkerClientId,
    document_url: &Url,
    storage_key: &str,
) -> Option<ServiceWorkerVersionId> {
    let registration_id = state
        .registrations
        .values()
        .filter(|registration| !registration.pending_unregistration)
        .filter(|registration| {
            service_worker_registration_matches_url(registration, document_url, storage_key)
        })
        .max_by_key(|registration| registration.scope_url.as_str().len())
        .map(|registration| registration.id)?;
    attach_controller_to_client_locked(state, registration_id, client_id)
}

pub(super) fn attach_controller_to_client_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
    client_id: ServiceWorkerClientId,
) -> Option<ServiceWorkerVersionId> {
    let registration = state.registrations.get_mut(&registration_id)?;
    let version_id = registration.active_version_id?;
    registration
        .controlled_client_ids
        .insert(client_id)
        .then_some(version_id)
}

pub(super) fn service_worker_registration_matches_url(
    registration: &ServiceWorkerRegistration,
    document_url: &Url,
    storage_key: &str,
) -> bool {
    service_worker_registration_storage_key_matches(registration, storage_key)
        && service_worker_scope_matches_url(&registration.scope_url, document_url)
}

pub(super) fn service_worker_registration_matches_client(
    registration: &ServiceWorkerRegistration,
    client: &ServiceWorkerClient,
) -> bool {
    service_worker_registration_matches_url(registration, &client.document_url, &client.storage_key)
}

pub(super) fn service_worker_registration_can_see_client(
    registration: &ServiceWorkerRegistration,
    client: &ServiceWorkerClient,
) -> bool {
    service_worker_registration_storage_key_matches(registration, &client.storage_key)
        && moli_url::same_origin(&registration.scope_url, &client.document_url)
}

fn service_worker_registration_storage_key_matches(
    registration: &ServiceWorkerRegistration,
    storage_key: &str,
) -> bool {
    registration.storage_key == storage_key
}
