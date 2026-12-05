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
    /// A removal can make a stored row stale. Empty reads cannot resurrect a registration.
    pub(super) fn registration_rows_stale(
        &self,
        removals: u64,
        rows: &[ServiceWorkerStoredRegistration],
    ) -> bool {
        self.registration_removals != removals && !rows.is_empty()
    }

    pub(super) fn registration_id_for_key(
        &self,
        key: &ServiceWorkerRegistrationKey,
    ) -> Option<ServiceWorkerRegistrationId> {
        self.registrations
            .values()
            .find(|registration| {
                !registration.pending_unregistration
                    && registration.storage_key == key.storage_key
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
            if !state.registration_rows_stale(removals, &rows) {
                self.restore_registration_rows_locked(&mut state, url, rows);
                return;
            }
        }
    }

    pub(crate) fn bind_storage_bucket_store(
        &self,
        store: crate::context_bootstrap::SharedStorageBucketStore,
    ) {
        let mut state = self.inner.state.lock();
        *self.inner.storage_bucket_store.lock() = Some(store.clone());
        for version in state.versions.values_mut() {
            version
                .launch_config
                .storage_bucket_store
                .get_or_insert_with(|| store.clone());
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
        self.resolve_registration_locked(state, &registration_key, stored, || {
            ServiceWorkerVersionLaunchConfig::from_queued_register_job(queued_job)
        })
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
        let stored = self
            .inner
            .resource_store
            .query_registrations(StoredRegistrationLookup::StorageKey {
                storage_key,
                document_url: matching_url,
            })
            .unwrap();
        self.restore_registration_rows_locked(state, document_url, stored)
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
            if state.registration_rows_stale(removals, &rows) {
                continue;
            }
            return Ok(self.resolve_registration_locked(&mut state, key, rows, || {
                self.restored_launch_config(&key.scope_url)
            }));
        }
    }

    fn restored_launch_config(&self, document_url: &Url) -> ServiceWorkerVersionLaunchConfig {
        ServiceWorkerVersionLaunchConfig::restored(
            document_url.clone(),
            self.inner.restored_worker_context_runtime.clone(),
            self.inner.browser_resource_runtime.clone(),
        )
    }

    /// The runtime may have loaded this key while SQLite was reading it.
    /// Only a new registration needs a launch configuration.
    pub(super) fn resolve_registration_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        key: &ServiceWorkerRegistrationKey,
        rows: Vec<ServiceWorkerStoredRegistration>,
        launch_config: impl FnOnce() -> ServiceWorkerVersionLaunchConfig,
    ) -> Option<ServiceWorkerRegistrationId> {
        if rows.is_empty() {
            return state.registration_id_for_key(key);
        }
        let id = self.restore_stored_registration_locked(state, key, rows, launch_config);
        state.publish_ready_registrations();
        id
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
        let ids = registrations
            .into_iter()
            .filter_map(|((storage_key, scope_url), stored)| {
                let key = ServiceWorkerRegistrationKey {
                    storage_key,
                    scope_url,
                };
                self.restore_stored_registration_locked(state, &key, stored, || {
                    self.restored_launch_config(document_url)
                })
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

    fn restore_stored_registration_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        key: &ServiceWorkerRegistrationKey,
        mut stored_versions: Vec<ServiceWorkerStoredRegistration>,
        launch_config: impl FnOnce() -> ServiceWorkerVersionLaunchConfig,
    ) -> Option<ServiceWorkerRegistrationId> {
        if let Some(id) = state.registration_id_for_key(key) {
            return Some(id);
        }
        stored_versions.retain(|stored| {
            super::super::static_router::within_registration_limit(&stored.router_rules)
                && stored
                    .router_rules
                    .iter()
                    .all(|rule| rule.condition.verify())
        });
        let stored = stored_versions.last()?;
        if !matches!(
            stored.lifecycle_state,
            ServiceWorkerVersionLifecycleState::Installed
                | ServiceWorkerVersionLifecycleState::Activated
        ) {
            return None;
        }
        let mut launch_config = launch_config();
        if launch_config.storage_bucket_store.is_none() {
            launch_config.storage_bucket_store = self.inner.storage_bucket_store.lock().clone();
        }
        let registration_id = self.next_unused_registration_id_locked(state);
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: stored.registration_order,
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
                    final_script_url: Some(stored.main_script_resource.metadata.final_url.clone()),
                    main_script_resource: Some(stored.main_script_resource),
                    imported_script_resources: stored.imported_script_resources,
                    fetch_handler_existence: stored.fetch_handler_existence,
                    fetch_handler_type: stored.fetch_handler_type,
                    router_rules: stored.router_rules,
                    ..ServiceWorkerVersion::new(
                        registration_id,
                        ServiceWorkerRunOwner::fresh(version_id),
                        stored.script_url.clone(),
                        stored.script_kind,
                        launch_config.clone(),
                        stored.lifecycle_state,
                    )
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

    pub(super) fn mark_registration_unregistered_locked(
        &self,
        registration: &mut ServiceWorkerRegistration,
    ) -> Result<bool, ServiceWorkerRegistrationError> {
        if registration.pending_unregistration {
            return Ok(false);
        }
        self.inner
            .resource_store
            .mark_registration_unregistered(registration.key())
            .map_err(registration_error_for_resource_store_failure)?;
        registration.pending_unregistration = true;
        Ok(true)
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
        router_rules: version.router_rules.clone(),
        registration_order: registration.registration_order,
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
