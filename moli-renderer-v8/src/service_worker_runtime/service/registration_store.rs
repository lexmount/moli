use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

use super::*;
use crate::service_worker_runtime::resource_store::{
    InstalledScript, InstalledScriptLookup, InstalledScriptSource,
};

fn service_worker_update_check_now_ms() -> u64 {
    let Ok(duration) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return 0;
    };
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}

pub(super) fn bump_registration_last_update_check_time_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
) {
    let now_ms = service_worker_update_check_now_ms();
    if let Some(registration) = state.registrations.get_mut(&registration_id) {
        let next_ms = match registration.last_update_check_time_ms {
            Some(previous_ms) if now_ms <= previous_ms => previous_ms.saturating_add(1),
            _ => now_ms,
        };
        registration.last_update_check_time_ms = Some(next_ms);
    }
}

impl ServiceWorkerRuntimeState {
    pub(super) fn registration_id_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Option<ServiceWorkerRegistrationId> {
        self.registrations
            .values()
            .find(|registration| {
                registration.storage_key == key.storage_key
                    && registration.scope_url == key.scope_url
            })
            .map(|registration| registration.id)
    }
}

impl ServiceWorkerRuntimeService {
    /// The first lookup can precede construction of the runtime itself. In
    /// that case no registration had been removed when the query started.
    pub(crate) async fn prepare_client_registrations(
        &self,
        url: &Url,
        storage_key: &str,
        initial: Option<Vec<ServiceWorkerStoredRegistration>>,
    ) {
        let mut initial = initial;
        loop {
            let (removals, rows) = if let Some(rows) = initial.take() {
                (0, rows)
            } else {
                let removals = self.inner.state.lock().registration_removals;
                let rows = match self
                    .inner
                    .resource_store
                    .registrations_for_url(storage_key, url)
                    .await
                {
                    Ok(rows) => rows,
                    Err(error) => {
                        tracing::warn!(%error, "could not restore Service Worker registrations");
                        return;
                    }
                };
                (removals, rows)
            };
            let mut state = self.inner.state.lock();
            if rows.is_empty() || state.registration_removals == removals {
                self.restore_registration_rows_locked(&mut state, url, rows);
                return;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn restore_stored_registration_for_queued_job_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        queued_job: &ServiceWorkerQueuedRegisterJob,
    ) -> Option<ServiceWorkerRegistrationId> {
        let registration_key = queued_job.registration_key();
        let stored = self
            .inner
            .resource_store
            .query_registrations(StoredRegistrationLookup::Key(&registration_key))
            .unwrap();
        let launch_config = ServiceWorkerVersionLaunchConfig::from_queued_register_job(queued_job);
        self.restore_stored_registration_locked(state, stored, launch_config)
    }

    #[cfg(test)]
    pub(super) fn restore_stored_registrations_for_document_url_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        document_url: &Url,
        storage_key: &str,
    ) -> Vec<ServiceWorkerRegistrationId> {
        self.restore_stored_registrations_in_context(
            state,
            document_url,
            storage_key,
            Some(document_url),
        )
    }

    #[cfg(test)]
    pub(super) fn restore_stored_registrations_in_context(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        document_url: &Url,
        storage_key: &str,
        matching_url: Option<&Url>,
    ) -> Vec<ServiceWorkerRegistrationId> {
        self.restore_loaded_registrations(
            state,
            document_url,
            StoredRegistrationLookup::StorageKey {
                storage_key,
                document_url: matching_url,
            },
        )
    }

    /// DevTools scope commands target one storage partition. Only a cold key
    /// waits for SQLite, and a concurrent removal invalidates any returned rows.
    #[cfg(feature = "devtools")]
    pub(super) fn ensure_registration_loaded(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Result<Option<ServiceWorkerRegistrationId>, String> {
        loop {
            let removals = {
                let state = self.inner.state.lock();
                if let Some(id) = state.registration_id_for_key(key) {
                    return Ok(Some(id));
                }
                state.registration_removals
            };
            let rows = self
                .inner
                .resource_store
                .query_registrations(StoredRegistrationLookup::Key(key))
                .map_err(|error| {
                    format!("Failed to read Service Worker registration: {error:#}")
                })?;
            let mut state = self.inner.state.lock();
            if rows.is_empty() {
                return Ok(state.registration_id_for_key(key));
            }
            if state.registration_removals != removals {
                continue;
            }
            let config = ServiceWorkerVersionLaunchConfig::restored(
                key.scope_url.clone(),
                self.inner.restored_worker_context_runtime.clone(),
                self.inner.browser_resource_runtime.clone(),
            );
            let id = self.restore_stored_registration_locked(&mut state, rows, config);
            state.publish_ready_registrations();
            return Ok(id);
        }
    }

    #[cfg(test)]
    fn restore_loaded_registrations(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        document_url: &Url,
        lookup: StoredRegistrationLookup<'_>,
    ) -> Vec<ServiceWorkerRegistrationId> {
        let stored = self
            .inner
            .resource_store
            .query_registrations(lookup)
            .unwrap();
        self.restore_registration_rows_locked(state, document_url, stored)
    }

    pub(super) fn restore_registration_rows_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        document_url: &Url,
        stored: Vec<ServiceWorkerStoredRegistration>,
    ) -> Vec<ServiceWorkerRegistrationId> {
        if stored.is_empty() {
            return Vec::new();
        }
        let mut registrations = BTreeMap::<_, Vec<_>>::new();
        for version in stored {
            registrations
                .entry((version.storage_key.clone(), version.scope_url.clone()))
                .or_default()
                .push(version);
        }
        let launch_config = ServiceWorkerVersionLaunchConfig::restored(
            document_url.clone(),
            self.inner.restored_worker_context_runtime.clone(),
            self.inner.browser_resource_runtime.clone(),
        );
        let ids = registrations
            .into_values()
            .filter_map(|stored| {
                self.restore_stored_registration_locked(state, stored, launch_config.clone())
            })
            .collect();
        state.publish_ready_registrations();
        ids
    }

    fn installed_script_lookup(
        &self,
        version_id: ServiceWorkerVersionId,
        request_url: &Url,
    ) -> anyhow::Result<Option<InstalledScriptSource>> {
        let state = self.inner.state.lock();
        let version = state
            .versions
            .get(&version_id)
            .filter(|version| {
                version.lifecycle_state != ServiceWorkerVersionLifecycleState::Redundant
            })
            .ok_or_else(|| anyhow::anyhow!("Service Worker version is no longer available"))?;
        if version.collecting_scripts() {
            return Ok(None);
        }
        let resource = version
            .main_script_resource
            .iter()
            .chain(version.imported_script_resources.values())
            .find(|script| script.metadata.request_url == *request_url)
            .ok_or_else(|| {
                anyhow::anyhow!("Service Worker script `{request_url}` was not installed")
            })?;
        // The snapshot is immutable once submitted. SQLite releases the shared
        // staged bytes only after commit, possibly before the service sees its reply.
        if version.lifecycle_state == ServiceWorkerVersionLifecycleState::Installing
            && let Some(bytes) = resource.staged_body()
        {
            return Ok(Some(InstalledScriptSource::Staged(Box::new((
                resource.clone(),
                bytes,
            )))));
        }
        Ok(Some(InstalledScriptSource::Stored(InstalledScriptLookup {
            version_id,
            request_url: request_url.clone(),
            digest: resource.metadata.body_sha256.clone(),
        })))
    }

    pub(crate) fn load_installed_script_for_run(
        &self,
        version_id: ServiceWorkerVersionId,
        request_url: &Url,
    ) -> Result<Option<InstalledScript>, String> {
        self.installed_script_lookup(version_id, request_url)
            .and_then(|lookup| {
                lookup
                    .map(|source| match source {
                        InstalledScriptSource::Staged(script) => Ok(*script),
                        InstalledScriptSource::Stored(lookup) => {
                            self.inner.resource_store.read_installed_source(lookup)
                        }
                    })
                    .transpose()
            })
            .map_err(|error| error.to_string())
    }

    pub(crate) fn enqueue_installed_script_for_run(
        &self,
        version_id: ServiceWorkerVersionId,
        request_url: Url,
        complete: impl FnOnce(Result<Option<InstalledScript>, String>) + Send + 'static,
    ) -> Result<(), String> {
        let service = self.clone();
        self.inner
            .resource_store
            .enqueue_installed_source(
                move || service.installed_script_lookup(version_id, &request_url),
                move |result| complete(result.map_err(|error| error.to_string())),
            )
            .map_err(|error| error.to_string())
    }

    pub(super) fn restore_stored_registration_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        stored_versions: Vec<ServiceWorkerStoredRegistration>,
        launch_config: ServiceWorkerVersionLaunchConfig,
    ) -> Option<ServiceWorkerRegistrationId> {
        let stored = stored_versions.last()?;
        let registration_key = ServiceWorkerRegistrationKey {
            scope_url: stored.scope_url.clone(),
            storage_key: stored.storage_key.clone(),
        };
        if let Some(id) = state.registration_id_for_key(&registration_key) {
            return Some(id);
        }
        if !matches!(
            stored.lifecycle_state,
            ServiceWorkerVersionLifecycleState::Installed
                | ServiceWorkerVersionLifecycleState::Activated
        ) {
            return None;
        }
        let registration_id = self.next_unused_registration_id_locked(state);
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                storage_key: stored.storage_key.clone(),
                scope_url: stored.scope_url.clone(),
                script_url: stored.script_url.clone(),
                installing_version_id: None,
                waiting_version_id: None,
                active_version_id: None,
                pending_unregistration: false,
                update_via_cache: stored.update_via_cache,
                navigation_preload_state: stored.navigation_preload_state.clone(),
                last_update_check_time_ms: stored.last_update_check_time_ms,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::new(),
            },
        );
        for stored in stored_versions {
            let version_id = stored.version_id;
            if state.versions.contains_key(&version_id) {
                tracing::warn!(
                    ?version_id,
                    "could not restore conflicting Service Worker version"
                );
                continue;
            }
            let registration = state.registrations.get_mut(&registration_id).unwrap();
            match stored.lifecycle_state {
                ServiceWorkerVersionLifecycleState::Installed => {
                    registration.waiting_version_id = Some(version_id);
                }
                ServiceWorkerVersionLifecycleState::Activated => {
                    registration.active_version_id = Some(version_id);
                }
                _ => continue,
            }
            state.versions.insert(
                version_id,
                ServiceWorkerVersion {
                    id: version_id,
                    registration_id,
                    script_url: stored.script_url.clone(),
                    final_script_url: Some(stored.main_script_resource.metadata.final_url.clone()),
                    main_script_resource: Some(stored.main_script_resource),
                    imported_script_resources: stored.imported_script_resources,
                    allow_identical_script_update: true,
                    should_pause_on_start_for_devtools: false,
                    script_kind: stored.script_kind,
                    fetch_handler_existence: stored.fetch_handler_existence,
                    fetch_handler_type: stored.fetch_handler_type,
                    launch_config: launch_config.clone(),
                    lifecycle_state: stored.lifecycle_state,
                    running_state: ServiceWorkerVersionRunningState::Stopped,
                    pending_start_events: VecDeque::new(),
                    pending_activation_fetch_events: VecDeque::new(),
                    in_flight_event_count: 0,
                    run: RendererServiceWorkerRunIdentity::fresh(),
                    pending_commit: None,
                    idle_timeout_token: None,
                    skip_waiting_requested: false,
                    clients_claim_requested: false,
                    last_start_error: None,
                },
            );
            state.record_target_created(
                registration_id,
                version_id,
                stored.script_url,
                stored.scope_url,
            );
        }
        Some(registration_id)
    }

    pub(super) fn next_unused_registration_id_locked(
        &self,
        state: &ServiceWorkerRuntimeState,
    ) -> ServiceWorkerRegistrationId {
        loop {
            let registration_id = ServiceWorkerRegistrationId(
                self.inner
                    .next_registration_id
                    .fetch_add(1, Ordering::Relaxed),
            );
            if !state.registrations.contains_key(&registration_id) {
                return registration_id;
            }
        }
    }

    pub(super) fn next_unused_version_id_locked(
        &self,
        state: &ServiceWorkerRuntimeState,
    ) -> ServiceWorkerVersionId {
        loop {
            let version_id = self.inner.resource_store.next_version_id();
            if !state.versions.contains_key(&version_id) {
                return version_id;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn store_installed_version_locked(
        &self,
        state: &ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Result<bool, ServiceWorkerRegistrationError> {
        let Some(record) =
            stored_registration_from_state_locked(state, registration_id, version_id)
        else {
            return Ok(false);
        };
        self.inner
            .resource_store
            .store_installed_version(record)
            .map(|()| true)
            .map_err(registration_error_for_resource_store_failure)
    }

    pub(super) fn persist_registration_options_locked(
        &self,
        registration: &ServiceWorkerRegistration,
    ) -> Result<(), ServiceWorkerRegistrationError> {
        if registration.pending_unregistration {
            return Ok(());
        }
        self.inner
            .resource_store
            .update_registration_options(
                registration.key(),
                registration.update_via_cache,
                &registration.navigation_preload_state,
                registration.last_update_check_time_ms,
            )
            .map_err(registration_error_for_resource_store_failure)
    }

    pub(super) fn set_registration_unregistered_locked(
        &self,
        registration: &mut ServiceWorkerRegistration,
        unregistered: bool,
    ) -> Result<bool, ServiceWorkerRegistrationError> {
        if registration.pending_unregistration == unregistered {
            return Ok(false);
        }
        self.inner
            .resource_store
            .set_registration_unregistered(registration.key(), unregistered)
            .map_err(registration_error_for_resource_store_failure)?;
        registration.pending_unregistration = unregistered;
        Ok(true)
    }

    pub(super) fn delete_registration_resources_for_key_locked(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) {
        if let Err(error) = self.inner.resource_store.delete_registration(key) {
            tracing::warn!(%error, "could not reap unregistered Service Worker resources");
        }
    }

    pub(super) fn retire_version_resources(&self, version_id: ServiceWorkerVersionId) {
        let result = self.inner.resource_store.enqueue_retirement(version_id, move |result| {
            if let Err(error) = result {
                tracing::warn!(%error, ?version_id, "could not reap retired Service Worker scripts");
            }
        });
        if let Err(error) = result {
            tracing::warn!(%error, ?version_id, "could not queue Service Worker script retirement");
        }
    }
}

pub(super) fn registration_error_for_resource_store_failure(
    error: anyhow::Error,
) -> ServiceWorkerRegistrationError {
    ServiceWorkerRegistrationError::abort(format!(
        "failed to store Service Worker registration resources: {error:#}"
    ))
}

pub(super) fn stored_registration_from_state_locked(
    state: &ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
    version_id: ServiceWorkerVersionId,
) -> Option<ServiceWorkerStoredRegistration> {
    let registration = state.registrations.get(&registration_id)?;
    if registration.pending_unregistration {
        return None;
    }
    let version = state.versions.get(&version_id)?;
    if version.registration_id != registration_id {
        return None;
    }
    let lifecycle_state = match version.lifecycle_state {
        ServiceWorkerVersionLifecycleState::Installing
            if registration.installing_version_id == Some(version_id) =>
        {
            ServiceWorkerVersionLifecycleState::Installed
        }
        #[cfg(test)]
        ServiceWorkerVersionLifecycleState::Installed
            if registration.waiting_version_id == Some(version_id) =>
        {
            version.lifecycle_state
        }
        #[cfg(test)]
        ServiceWorkerVersionLifecycleState::Activated
            if registration.active_version_id == Some(version_id) =>
        {
            version.lifecycle_state
        }
        _ => return None,
    };
    let main_script_resource = version.main_script_resource.clone()?;
    Some(ServiceWorkerStoredRegistration {
        version_id,
        storage_key: registration.storage_key.clone(),
        scope_url: registration.scope_url.clone(),
        script_url: version.script_url.clone(),
        script_kind: version.script_kind,
        update_via_cache: registration.update_via_cache,
        navigation_preload_state: registration.navigation_preload_state.clone(),
        lifecycle_state,
        fetch_handler_existence: version.fetch_handler_existence,
        fetch_handler_type: version.fetch_handler_type,
        last_update_check_time_ms: registration.last_update_check_time_ms,
        main_script_resource,
        imported_script_resources: version.imported_script_resources.clone(),
    })
}
