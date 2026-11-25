use crate::service_worker_request_ids::{
    ServiceWorkerRegistrationRequestId, ServiceWorkerUnregisterRequestId,
};

use super::*;
use moli_fetch::RequestCacheMode;

fn same_registration_options_fast_path_snapshot(
    state: &ServiceWorkerRuntimeState,
    registration: &ServiceWorkerRegistration,
    script_url: &Url,
    script_kind: WorkerScriptKind,
    update_via_cache: ServiceWorkerUpdateViaCache,
    main_script_update_check_available: bool,
) -> Option<ServiceWorkerRegistrationSnapshot> {
    registration.active_version_id?;
    if registration.update_via_cache != update_via_cache {
        return None;
    }
    let newest_version_id = registration
        .installing_version_id
        .or(registration.waiting_version_id)
        .or(registration.active_version_id)?;
    let newest_version = state.versions.get(&newest_version_id)?;
    if newest_version.script_url != *script_url || newest_version.script_kind != script_kind {
        return None;
    }
    if main_script_update_check_available && newest_version.main_script_resource.is_some() {
        return None;
    }
    Some(service_worker_registration_snapshot(state, registration))
}

pub(super) fn newest_worker_for_update_locked<'a>(
    state: &'a ServiceWorkerRuntimeState,
    registration: &ServiceWorkerRegistration,
) -> Option<&'a ServiceWorkerVersion> {
    published_installing_version(state, registration).or_else(|| {
        state.versions.get(
            &registration
                .waiting_version_id
                .or(registration.active_version_id)?,
        )
    })
}

impl ServiceWorkerRuntimeService {
    pub(super) fn version_should_pause_on_start_for_devtools_locked(
        state: &ServiceWorkerRuntimeState,
        version_id: ServiceWorkerVersionId,
    ) -> bool {
        state
            .versions
            .get(&version_id)
            .is_some_and(|version| version.should_pause_on_start_for_devtools)
    }

    fn record_force_update_page_load_devtools_message_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        queued_job: &ServiceWorkerQueuedRegisterJob,
    ) {
        if queued_job.force_update_page_load_waiter_ids.is_empty() {
            return;
        }
        state.record_target_console_message(
            version_id,
            run,
            RendererServiceWorkerConsoleMessage {
                reported_by_inspector: false,
                message: SERVICE_WORKER_FORCE_UPDATE_DEVTOOLS_CONSOLE_MESSAGE.to_owned(),
                args: Vec::new(),
                stack: None,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn start_registration(
        &self,
        script_url: Url,
        scope_url: Url,
        document_url: Url,
        script_kind: WorkerScriptKind,
        request_client: ResourceRequestClient,
        network_policy: WorkerNetworkPolicy,
        browser_context_runtime: RendererBrowserContextRuntime,
        broadcast_channel_top_level_site: Option<String>,
        indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
        storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
        update_via_cache: ServiceWorkerUpdateViaCache,
        register_request_id: ServiceWorkerRegistrationRequestId,
        register_document_owner_identity: u64,
        register_completion_tx: RendererPageServiceWorkerTaskSender,
    ) {
        let storage_key =
            ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
        self.start_registration_with_storage_key(
            script_url,
            scope_url,
            document_url,
            storage_key,
            script_kind,
            request_client,
            network_policy,
            browser_context_runtime,
            broadcast_channel_top_level_site,
            indexed_db_manager,
            storage_bucket_store,
            update_via_cache,
            None,
            register_request_id,
            crate::window_document_identity::WindowDocumentOwner::for_test(
                register_document_owner_identity,
            ),
            register_completion_tx,
        );
    }

    pub(crate) fn start_registration_with_storage_key(
        &self,
        script_url: Url,
        scope_url: Url,
        document_url: Url,
        storage_key: String,
        script_kind: WorkerScriptKind,
        request_client: ResourceRequestClient,
        network_policy: WorkerNetworkPolicy,
        browser_context_runtime: RendererBrowserContextRuntime,
        broadcast_channel_top_level_site: Option<String>,
        indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
        storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
        update_via_cache: ServiceWorkerUpdateViaCache,
        client_id: Option<ServiceWorkerClientId>,
        register_request_id: ServiceWorkerRegistrationRequestId,
        register_document_owner: crate::window_document_identity::WindowDocumentOwner,
        register_completion_tx: RendererPageServiceWorkerTaskSender,
    ) {
        let subscription = client_id.and_then(|client_id| {
            self.inner
                .state
                .lock()
                .document_subscription(client_id, &register_completion_tx)
        });
        self.start_registration_job(
            crate::service_worker_runtime::ServiceWorkerRegistrationRequest {
                script_url,
                scope_url,
                document_url,
                storage_key,
                script_kind,
                update_via_cache,
                request_client,
                network_policy,
                worker_context_runtime: browser_context_runtime.worker_context_runtime(),
                broadcast_channel_top_level_site,
                indexed_db_manager,
                storage_bucket_store,
                completion: ServiceWorkerRegisterJob::window(
                    register_request_id,
                    register_document_owner,
                    register_completion_tx,
                    subscription,
                ),
            },
        );
    }

    pub(crate) fn start_registration_job(
        &self,
        request: crate::service_worker_runtime::ServiceWorkerRegistrationRequest,
    ) {
        self.start_queued_register_job(ServiceWorkerQueuedRegisterJob {
            job_kind: ServiceWorkerRegistrationJobKind::Register,
            script_url: request.script_url,
            scope_url: request.scope_url,
            document_url: request.document_url,
            storage_key: request.storage_key,
            script_kind: request.script_kind,
            update_via_cache: request.update_via_cache,
            force_bypass_cache: false,
            skip_script_comparison: false,
            skip_waiting_after_install: false,
            force_update_page_load_waiter_ids: Vec::new(),
            request_client: request.request_client,
            network_policy: request.network_policy,
            worker_context_runtime: request.worker_context_runtime,
            broadcast_channel_top_level_site: request.broadcast_channel_top_level_site,
            indexed_db_manager: request.indexed_db_manager,
            storage_bucket_store: request.storage_bucket_store,
            callbacks: vec![request.completion],
        });
    }

    pub(crate) fn start_registration_update(
        &self,
        request: crate::service_worker_runtime::ServiceWorkerContainerUpdate,
    ) {
        let newest = {
            let state = self.inner.state.lock();
            (|| {
                let registration = state
                    .registrations
                    .get(&request.registration_id)
                    .filter(|registration| registration.storage_key == request.storage_key)
                    .ok_or_else(|| {
                        ServiceWorkerRegistrationError::new(
                            ServiceWorkerRegistrationErrorKind::InvalidState,
                            "The ServiceWorker registration has no worker.",
                        )
                    })?;
                let newest = newest_worker_for_update_locked(&state, registration)
                    .ok_or_else(|| {
                        ServiceWorkerRegistrationError::new(
                            ServiceWorkerRegistrationErrorKind::InvalidState,
                            "The ServiceWorker registration has no worker.",
                        )
                    })?;
                if request
                    .caller_version_id
                    .and_then(|id| state.versions.get(&id))
                    .is_some_and(|caller| {
                        caller.lifecycle_state == ServiceWorkerVersionLifecycleState::Installing
                    })
                {
                    return Err(ServiceWorkerRegistrationError::new(
                        ServiceWorkerRegistrationErrorKind::InvalidState,
                        "An installing ServiceWorker cannot call update().",
                    ));
                }
                Ok((
                    registration.scope_url.clone(),
                    newest.script_url.clone(),
                    newest.script_kind,
                    registration.update_via_cache,
                ))
            })()
        };
        let (scope_url, script_url, script_kind, update_via_cache) = match newest {
            Ok(newest) => newest,
            Err(error) => {
                request.completion.send(Err(error));
                return;
            }
        };
        self.start_queued_register_job(ServiceWorkerQueuedRegisterJob {
            job_kind: ServiceWorkerRegistrationJobKind::Update(request.registration_id),
            script_url,
            scope_url,
            document_url: request.document_url,
            storage_key: request.storage_key,
            script_kind,
            update_via_cache,
            force_bypass_cache: false,
            skip_script_comparison: false,
            skip_waiting_after_install: false,
            force_update_page_load_waiter_ids: Vec::new(),
            request_client: request.request_client,
            network_policy: request.network_policy,
            worker_context_runtime: request.worker_context_runtime,
            broadcast_channel_top_level_site: request.broadcast_channel_top_level_site,
            indexed_db_manager: request.indexed_db_manager,
            storage_bucket_store: request.storage_bucket_store,
            callbacks: vec![request.completion],
        });
    }

    pub(crate) fn start_update_registration_with_storage_key(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        document_url: Url,
        storage_key: String,
        request_client: ResourceRequestClient,
        network_policy: WorkerNetworkPolicy,
        browser_context_runtime: RendererBrowserContextRuntime,
        broadcast_channel_top_level_site: Option<String>,
        indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
        storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
        client_id: Option<ServiceWorkerClientId>,
        register_request_id: ServiceWorkerRegistrationRequestId,
        register_document_owner: crate::window_document_identity::WindowDocumentOwner,
        register_completion_tx: RendererPageServiceWorkerTaskSender,
    ) {
        let progress = {
            let mut state = self.inner.state.lock();
            let subscription = client_id.and_then(|client_id| {
                state.document_subscription(client_id, &register_completion_tx)
            });
            let callback = ServiceWorkerRegisterJob::window(
                register_request_id,
                register_document_owner,
                register_completion_tx,
                subscription,
            );
            let newest = state
                .registrations
                .get(&registration_id)
                .filter(|registration| {
                    registration.scope_url == scope_url && registration.storage_key == storage_key
                })
                .and_then(|registration| {
                    newest_worker_for_update_locked(&state, registration)
                        .map(|worker| (worker, registration.update_via_cache))
                });
            match newest {
                Some((worker, update_via_cache)) => {
                    let queued_job = ServiceWorkerQueuedRegisterJob {
                        job_kind: ServiceWorkerRegistrationJobKind::Update(registration_id),
                        script_url: worker.script_url.clone(),
                        scope_url,
                        document_url,
                        storage_key,
                        script_kind: worker.script_kind,
                        update_via_cache,
                        force_bypass_cache: false,
                        skip_script_comparison: false,
                        skip_waiting_after_install: false,
                        force_update_page_load_waiter_ids: Vec::new(),
                        request_client,
                        network_policy,
                        worker_context_runtime: browser_context_runtime.worker_context_runtime(),
                        broadcast_channel_top_level_site,
                        indexed_db_manager,
                        storage_bucket_store,
                        callbacks: vec![callback],
                    };
                    self.start_queued_register_job_locked(&mut state, queued_job)
                }
                None => {
                    callback.send(Err(ServiceWorkerRegistrationError::invalid_state(
                        "Failed to update a ServiceWorkerRegistration: No service worker is available.",
                    )));
                    Vec::new()
                }
            }
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
    }

    pub(super) fn start_queued_register_job(&self, queued_job: ServiceWorkerQueuedRegisterJob) {
        let progress = {
            let mut state = self.inner.state.lock();
            self.start_queued_register_job_locked(&mut state, queued_job)
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
    }

    pub(super) fn start_queued_register_job_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        queued_job: ServiceWorkerQueuedRegisterJob,
    ) -> Vec<LifecycleProgress> {
        let registration_key = queued_job.registration_key();
        if state
            .job_coordinator
            .scope_waiting_for_store(&registration_key)
            || (matches!(
                queued_job.job_kind,
                ServiceWorkerRegistrationJobKind::Register
            ) && !self.inner.resource_store.can_register_without_lookup()
                && !state
                    .registrations
                    .values()
                    .any(|reg| reg.key() == registration_key))
        {
            return state
                .job_coordinator
                .enqueue_register_waiting_for_store(registration_key.clone(), queued_job)
                .then_some(LifecycleProgress::LookupRegistration(registration_key))
                .into_iter()
                .collect();
        }
        self.start_prepared_register_job_locked(state, queued_job)
    }

    fn start_prepared_register_job_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        mut queued_job: ServiceWorkerQueuedRegisterJob,
    ) -> Vec<LifecycleProgress> {
        let registration_key = queued_job.registration_key();
        let is_update = matches!(
            queued_job.job_kind,
            ServiceWorkerRegistrationJobKind::Update(_)
        );
        let existing_registration_id = state
            .registrations
            .values()
            .find(|registration| {
                !registration.pending_unregistration && registration.key() == registration_key
            })
            .map(|registration| registration.id);
        if let ServiceWorkerRegistrationJobKind::Update(expected_id) = queued_job.job_kind
            && existing_registration_id != Some(expected_id)
        {
            return complete_register_job_locked(
                state,
                queued_job,
                Err(ServiceWorkerRegistrationError::type_error(
                    "Failed to update a ServiceWorkerRegistration: The registration no longer exists.",
                )),
            );
        }
        let registration_id = existing_registration_id
            .unwrap_or_else(|| self.create_registration_for_job_locked(state, &queued_job));
        let (installing_version_id, registration_scope_url, registration_update_via_cache) = {
            let Some(registration) = state.registrations.get(&registration_id) else {
                return force_update_waiter_completion_locked(
                    state,
                    queued_job.force_update_page_load_waiter_ids,
                )
                .into_iter()
                .collect();
            };
            (
                registration.installing_version_id,
                registration.scope_url.clone(),
                registration.update_via_cache,
            )
        };
        // Only coalesce with the currently active front job when no subsequent
        // jobs (such as a queued unregister) are waiting behind it.
        let has_queued_jobs = state.job_coordinator.has_jobs(&registration_key);
        let pending_update_check_matches = state
            .pending_main_script_update_checks
            .get(&registration_id)
            .map(|pending_update_check| pending_update_check.matches_registration_job(&queued_job));
        if let Some(matches_pending_update_check) = pending_update_check_matches {
            if matches_pending_update_check && !has_queued_jobs {
                let waiter_ids = queued_job.force_update_page_load_waiter_ids.clone();
                let new_version_id = {
                    let pending_update_check = state
                        .pending_main_script_update_checks
                        .get_mut(&registration_id)
                        .expect("pending update check should exist");
                    let new_version_id = pending_update_check.new_version_id;
                    pending_update_check.append_callbacks_from(queued_job);
                    new_version_id
                };
                state.bind_force_update_page_load_waiters(new_version_id, waiter_ids);
            } else {
                state
                    .job_coordinator
                    .enqueue_register(registration_key, queued_job);
            }
            Vec::new()
        } else if let Some(installing_version_id) = installing_version_id {
            let matching_register = !is_update
                && !has_queued_jobs
                && state
                    .versions
                    .get(&installing_version_id)
                    .is_some_and(|version| {
                        version.script_url == queued_job.script_url
                            && version.script_kind == queued_job.script_kind
                            && registration_scope_url == queued_job.scope_url
                            && registration_update_via_cache == queued_job.update_via_cache
                    });
            if matching_register
                && let Some(pending_job) =
                    state
                        .registrations
                        .get_mut(&registration_id)
                        .and_then(|registration| {
                            registration
                                .pending_register_jobs
                                .get_mut(&installing_version_id)
                        })
                && pending_job.accepts_equivalent_job(queued_job.job_kind)
            {
                pending_job
                    .add_callbacks(queued_job.callbacks, queued_job.skip_waiting_after_install);
                state.bind_force_update_page_load_waiters(
                    installing_version_id,
                    queued_job.force_update_page_load_waiter_ids,
                );
            } else {
                state
                    .job_coordinator
                    .enqueue_register(registration_key, queued_job);
            }
            Vec::new()
        } else if !is_update
            && !queued_job.skip_script_comparison
            && let Some(snapshot) =
                state
                    .registrations
                    .get(&registration_id)
                    .and_then(|registration| {
                        same_registration_options_fast_path_snapshot(
                            state,
                            registration,
                            &queued_job.script_url,
                            queued_job.script_kind,
                            queued_job.update_via_cache,
                            true,
                        )
                    })
        {
            complete_register_job_locked(state, queued_job, Ok(snapshot))
        } else {
            if let ServiceWorkerRegistrationJobKind::Update(expected_id) = queued_job.job_kind
                && let Err(message) = validate_and_refresh_update_job_locked(
                    state,
                    Some(registration_id),
                    expected_id,
                    &mut queued_job,
                )
            {
                return complete_register_job_locked(
                    state,
                    queued_job,
                    Err(ServiceWorkerRegistrationError::type_error(message)),
                );
            }
            self.start_validated_register_job_locked(state, registration_id, queued_job)
                .into_iter()
                .collect()
        }
    }

    pub(super) fn finish_registration_lookup_for_job_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        key: ServiceWorkerRegistrationKey,
        result: anyhow::Result<Vec<ServiceWorkerStoredRegistration>>,
    ) -> Vec<LifecycleProgress> {
        if !state.job_coordinator.finish_scope_lookup(&key) {
            return Vec::new();
        }
        let rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                let error =
                    super::registration_store::registration_error_for_resource_store_failure(error);
                let mut progress = Vec::new();
                while let Some(job) = state.job_coordinator.pop_next(&key) {
                    match job {
                        ServiceWorkerQueuedJob::Register(job) => progress.extend(
                            complete_register_job_locked(state, *job, Err(error.clone())),
                        ),
                        ServiceWorkerQueuedJob::Unregister(mut job) => {
                            job.mark_pending();
                            job.send_all(Err(error.clone()));
                        }
                    }
                }
                return progress;
            }
        };
        let Some(ServiceWorkerQueuedJob::Register(job)) = state.job_coordinator.pop_next(&key)
        else {
            unreachable!("the front register job owns the scope lookup");
        };
        if !rows.is_empty() {
            let config = ServiceWorkerVersionLaunchConfig::from_queued_register_job(&job);
            self.restore_stored_registration_locked(state, rows, config);
            state.publish_ready_registrations();
        }
        let mut progress = self.start_prepared_register_job_locked(state, *job);
        // An immediately completed register must release the next scope job.
        let registration_id = state
            .registrations
            .values()
            .find(|reg| reg.key() == key)
            .map(|reg| reg.id);
        progress.extend(if let Some(id) = registration_id {
            self.advance_registration_job_queue_locked(state, id)
        } else {
            self.advance_registration_jobs_for_key_locked(state, &key, None)
        });
        progress
    }

    fn create_registration_for_job_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        job: &ServiceWorkerQueuedRegisterJob,
    ) -> ServiceWorkerRegistrationId {
        let id = self.next_unused_registration_id_locked(state);
        let registration_order = self.inner.resource_store.allocate_registration_order();
        state.registrations.insert(
            id,
            ServiceWorkerRegistration {
                id,
                registration_order,
                storage_key: job.storage_key.clone(),
                scope_url: job.scope_url.clone(),
                script_url: job.script_url.clone(),
                installing_version_id: None,
                waiting_version_id: None,
                active_version_id: None,
                pending_unregistration: false,
                update_via_cache: job.update_via_cache,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::new(),
            },
        );
        id
    }

    #[cfg(test)]
    pub(super) fn mark_registration_unregistered(&self, scope_url: &Url) -> bool {
        match self.start_unregistration_job(
            scope_url,
            ServiceWorkerRegistrationKey::storage_key_for_scope_url(scope_url),
            None,
        ) {
            ServiceWorkerUnregisterStart::Completed(result) => result.unwrap_or(false),
            ServiceWorkerUnregisterStart::Queued => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn start_unregistration(
        &self,
        scope_url: &Url,
        request_id: ServiceWorkerUnregisterRequestId,
        document_owner_identity: u64,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) -> ServiceWorkerUnregisterStart {
        self.start_unregistration_with_storage_key(
            scope_url,
            ServiceWorkerRegistrationKey::storage_key_for_scope_url(scope_url),
            request_id,
            crate::window_document_identity::WindowDocumentOwner::for_test(document_owner_identity),
            completion_tx,
        )
    }

    pub(crate) fn start_unregistration_with_storage_key(
        &self,
        scope_url: &Url,
        storage_key: String,
        request_id: ServiceWorkerUnregisterRequestId,
        document_owner: crate::window_document_identity::WindowDocumentOwner,
        completion_tx: RendererPageServiceWorkerTaskSender,
    ) -> ServiceWorkerUnregisterStart {
        self.start_unregistration_job(
            scope_url,
            storage_key,
            Some(ServiceWorkerUnregisterJob::Page {
                request_id,
                document_owner,
                completion_tx,
            }),
        )
    }

    pub(crate) fn start_unregistration_from_worker(
        &self,
        scope_url: &Url,
        storage_key: String,
        request_id: ServiceWorkerUnregisterRequestId,
        completion_tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerMessage>,
    ) {
        self.start_unregistration_job(
            scope_url,
            storage_key,
            Some(ServiceWorkerUnregisterJob::Worker {
                request_id,
                completion_tx,
            }),
        );
    }

    pub(super) fn start_unregistration_job(
        &self,
        scope_url: &Url,
        storage_key: String,
        job: Option<ServiceWorkerUnregisterJob>,
    ) -> ServiceWorkerUnregisterStart {
        let (start, progress) = {
            let mut state = self.inner.state.lock();
            let registration_key =
                ServiceWorkerRegistrationKey::for_scope_and_storage_key(scope_url, storage_key);
            if state
                .job_coordinator
                .scope_waiting_for_store(&registration_key)
            {
                state
                    .job_coordinator
                    .enqueue_unregister(registration_key, job);
                return ServiceWorkerUnregisterStart::Queued;
            }
            let Some(registration_id) = state
                .registrations
                .values()
                .find(|registration| {
                    !registration.pending_unregistration && registration.key() == registration_key
                })
                .map(|registration| registration.id)
            else {
                return ServiceWorkerUnregisterStart::complete(job, Ok(false));
            };
            let Some(registration) = state.registrations.get(&registration_id) else {
                return ServiceWorkerUnregisterStart::complete(job, Ok(false));
            };
            let register_job_in_progress = registration.installing_version_id.is_some()
                || state
                    .pending_main_script_update_checks
                    .contains_key(&registration_id);
            if registration.pending_unregistration
                || state
                    .job_coordinator
                    .has_queued_unregistration(&registration_key)
            {
                if register_job_in_progress && job.is_some() {
                    state
                        .job_coordinator
                        .enqueue_unregister(registration_key, job);
                    return ServiceWorkerUnregisterStart::Queued;
                }
                return ServiceWorkerUnregisterStart::complete(job, Ok(false));
            }
            if register_job_in_progress {
                state
                    .job_coordinator
                    .enqueue_unregister(registration_key, job);
                (ServiceWorkerUnregisterStart::Queued, Vec::new())
            } else {
                let Some(registration) = state.registrations.get_mut(&registration_id) else {
                    return ServiceWorkerUnregisterStart::complete(job, Ok(false));
                };
                let result = self.mark_registration_unregistered_locked(registration);
                if result.is_err() {
                    return ServiceWorkerUnregisterStart::complete(job, result);
                }
                let progress = self.unregistration_progress_for_registration_if_ready_locked(
                    &mut state,
                    registration_id,
                );
                (
                    ServiceWorkerUnregisterStart::complete(job, result),
                    progress,
                )
            }
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
        start
    }

    pub(crate) fn clear_registrations_for_storage_key(&self, storage_key: &str) {
        let (aborted_jobs, progress) = {
            let mut state = self.inner.state.lock();
            let mut aborted_jobs = state
                .job_coordinator
                .abort_matching(|key| key.storage_key == storage_key);
            let registration_ids = state
                .registrations
                .values()
                .filter(|registration| registration.storage_key == storage_key)
                .map(|registration| registration.id)
                .collect::<Vec<_>>();
            if let Err(error) = self.inner.resource_store.delete_registrations_for_storage_key(storage_key) {
                tracing::warn!(%error, "could not clear persisted Service Worker registrations");
            }
            let mut progress = Vec::new();
            for registration_id in registration_ids {
                if let Some(update) = state
                    .pending_main_script_update_checks
                    .remove(&registration_id)
                {
                    aborted_jobs.push(update.abort());
                }
                let registration = state
                    .registrations
                    .get_mut(&registration_id)
                    .expect("registration selected for clearing");
                let callbacks = registration.abort_pending_register_jobs();
                if !callbacks.is_empty() {
                    aborted_jobs.push(ServiceWorkerAbortedJob::Register(callbacks));
                }
                let controlled_clients = std::mem::take(&mut registration.controlled_client_ids);
                progress.extend(self.clear_registration_locked(&mut state, registration_id));
                for client_id in controlled_clients {
                    if let Some(client) = state.live_clients.get(&client_id) {
                        client.send_controller_change(None);
                    }
                }
            }
            (aborted_jobs, progress)
        };
        for job in aborted_jobs {
            Self::send_aborted_job(job);
        }
        for step in progress {
            self.run_lifecycle_progress(step);
        }
    }

    pub(super) fn cleanup_failed_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        failed_version_id: ServiceWorkerVersionId,
    ) -> Vec<LifecycleProgress> {
        if registration_has_installed_version_locked(state, registration_id)
            || state
                .registrations
                .get(&registration_id)
                .is_some_and(|registration| registration.installing_version_id.is_some())
        {
            let mut progress = remove_version_and_shutdown_host_locked(state, failed_version_id);
            progress.extend(self.advance_registration_job_queue_locked(state, registration_id));
            return progress;
        }

        let Some(registration_key) = state
            .registrations
            .get(&registration_id)
            .map(ServiceWorkerRegistration::key)
        else {
            let progress = remove_version_and_shutdown_host_locked(state, failed_version_id);
            return progress;
        };

        if !state
            .registrations
            .values()
            .any(|other| other.id != registration_id && other.key() == registration_key)
        {
            self.delete_registration_resources_for_key_locked(&registration_key);
        }
        let mut progress = self.clear_registration_locked(state, registration_id);
        progress.extend(self.advance_registration_jobs_for_key_locked(
            state,
            &registration_key,
            None,
        ));
        progress
    }

    #[cfg(test)]
    pub(super) fn store_registration_resources_for_test(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Result<bool, ServiceWorkerRegistrationError> {
        let state = self.inner.state.lock();
        self.store_installed_version_locked(&state, registration_id, version_id)
    }

    pub(super) fn start_main_script_update_check_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        queued_job: ServiceWorkerQueuedRegisterJob,
    ) -> Option<ServiceWorkerMainScriptUpdateCheckStart> {
        let registration = state.registrations.get(&registration_id)?;
        if registration.installing_version_id.is_some()
            || (registration.waiting_version_id.is_none()
                && registration.active_version_id.is_none())
            || registration.update_via_cache != queued_job.update_via_cache
        {
            return None;
        }
        let newest_version_id = registration
            .waiting_version_id
            .or(registration.active_version_id)?;
        let newest_version = state.versions.get(&newest_version_id)?;
        let newest_resource = newest_version.main_script_resource.as_ref()?;
        if newest_version.script_url != queued_job.script_url
            || newest_version.script_kind != queued_job.script_kind
        {
            return None;
        }
        let newest_body_sha256 = newest_resource.metadata.body_sha256.clone();
        let imported_scripts = newest_version
            .imported_script_resources
            .values()
            .filter(|script| matches!(script.metadata.request_url.scheme(), "http" | "https"))
            .cloned()
            .collect();
        let (new_version_id, _, _, _) =
            self.create_installing_version_locked(state, registration_id, &queued_job, false)?;
        state.bind_force_update_page_load_waiters(
            new_version_id,
            queued_job.force_update_page_load_waiter_ids.clone(),
        );
        let load_params = ServiceWorkerScriptLoadParams {
            script_url: queued_job.script_url.clone(),
            scope_url: queued_job.scope_url.clone(),
            document_url: queued_job.document_url.clone(),
            request_client: queued_job.request_client.clone(),
            cache_mode: main_script_update_check_cache_mode(
                queued_job.update_via_cache,
                queued_job.force_bypass_cache,
            ),
        };
        let update_check_params = ServiceWorkerScriptUpdateCheckParams {
            main_script: load_params,
            script_kind: queued_job.script_kind,
            newest_main_body_sha256: newest_body_sha256.clone(),
            imported_scripts,
            imported_script_cache_mode: imported_script_update_check_cache_mode(
                queued_job.update_via_cache,
                queued_job.force_bypass_cache,
            ),
            skip_script_comparison: queued_job.skip_script_comparison,
        };
        let pause_until_debugger =
            Self::version_should_pause_on_start_for_devtools_locked(state, new_version_id);
        let mut pending_update_check = ServiceWorkerPendingMainScriptUpdateCheck::new(
            queued_job,
            newest_version_id,
            newest_body_sha256,
            new_version_id,
        );
        if pause_until_debugger {
            pending_update_check.defer_until_debugger(update_check_params.clone());
        }
        state
            .pending_main_script_update_checks
            .insert(registration_id, pending_update_check);
        if pause_until_debugger {
            Some(ServiceWorkerMainScriptUpdateCheckStart::WaitForDebugger)
        } else {
            Some(ServiceWorkerMainScriptUpdateCheckStart::Start(Box::new((
                registration_id,
                update_check_params,
            ))))
        }
    }

    pub(super) fn start_main_script_update_check(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        load_params: ServiceWorkerScriptUpdateCheckParams,
    ) {
        let service_for_task = self.clone();
        let spawn_result = std::thread::Builder::new()
            .name(format!(
                "service-worker-update-check-{}",
                registration_id.as_u64()
            ))
            .spawn(move || {
                let result = load_service_worker_script_update_check(&load_params);
                service_for_task
                    .enqueue_main_script_update_check_completed(registration_id, result);
            });
        if let Err(error) = spawn_result {
            self.enqueue_main_script_update_check_completed(
                registration_id,
                Err(ServiceWorkerScriptUpdateCheckFailure::internal(format!(
                    "service worker script update check failed to start: {error}"
                ))),
            );
        }
    }

    fn start_validated_register_job_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        queued_job: ServiceWorkerQueuedRegisterJob,
    ) -> Option<LifecycleProgress> {
        if let Some(update_check) =
            self.start_main_script_update_check_locked(state, registration_id, queued_job.clone())
        {
            return match update_check {
                ServiceWorkerMainScriptUpdateCheckStart::Start(update_check) => {
                    Some(LifecycleProgress::StartMainScriptUpdateCheck(update_check))
                }
                ServiceWorkerMainScriptUpdateCheckStart::WaitForDebugger => None,
            };
        }

        let waiter_ids = queued_job.force_update_page_load_waiter_ids.clone();
        if let Some(launch) = self.start_queued_registration_now_with_preloaded_script(
            state,
            registration_id,
            queued_job,
            None,
        ) {
            Some(LifecycleProgress::StartWorker(Box::new(launch)))
        } else {
            force_update_waiter_completion_locked(state, waiter_ids)
        }
    }

    pub(super) fn start_queued_registration_now_with_preloaded_script(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        mut queued_job: ServiceWorkerQueuedRegisterJob,
        preloaded_script: Option<LoadedServiceWorkerScript>,
    ) -> Option<ServiceWorkerQueuedLaunch> {
        let allow_identical_script_update = preloaded_script.is_none();
        let (version_id, owner, launch_config, host) = self.create_installing_version_locked(
            state,
            registration_id,
            &queued_job,
            allow_identical_script_update,
        )?;
        state.bind_force_update_page_load_waiters(
            version_id,
            queued_job.force_update_page_load_waiter_ids.clone(),
        );
        self.record_force_update_page_load_devtools_message_locked(
            state,
            version_id,
            host.run_identity(),
            &queued_job,
        );
        let register_callbacks = std::mem::take(&mut queued_job.callbacks);
        let mut pending_register_job = ServiceWorkerPendingRegisterJob::new_with_options(
            queued_job.job_kind,
            register_callbacks,
            queued_job.skip_waiting_after_install,
        );
        pending_register_job.start_update();
        let registration = state.registrations.get_mut(&registration_id)?;
        registration
            .pending_register_jobs
            .insert(version_id, pending_register_job);

        let request_client = launch_config.request_client();
        Some(ServiceWorkerQueuedLaunch {
            params: ServiceWorkerLaunchParams {
                registration_id,
                run_owner: owner,
                script_url: queued_job.script_url,
                scope_url: queued_job.scope_url,
                storage_key: queued_job.storage_key,
                document_url: launch_config.document_url,
                script_kind: queued_job.script_kind,
                request_client,
                network_policy: launch_config.network_policy,
                worker_context_runtime: launch_config.worker_context_runtime,
                broadcast_channel_top_level_site: launch_config.broadcast_channel_top_level_site,
                indexed_db_manager: launch_config.indexed_db_manager,
                storage_bucket_store: launch_config.storage_bucket_store,
                pause_evaluation_until_debugger: false,
            },
            host,
            preloaded_script,
        })
    }

    pub(super) fn start_precreated_queued_registration_with_preloaded_script(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        new_version_id: ServiceWorkerVersionId,
        mut queued_job: ServiceWorkerQueuedRegisterJob,
        preloaded_script: LoadedServiceWorkerScript,
    ) -> Option<ServiceWorkerQueuedLaunch> {
        let registration = state.registrations.get_mut(&registration_id)?;
        if registration.installing_version_id != Some(new_version_id) {
            return None;
        }
        let version = state.versions.get(&new_version_id)?;
        if version.registration_id != registration_id
            || version.lifecycle_state != ServiceWorkerVersionLifecycleState::Installing
            || version.script_url != queued_job.script_url
            || version.script_kind != queued_job.script_kind
        {
            return None;
        }
        let ServiceWorkerVersionRunningState::Starting { host } = &version.running_state else {
            return None;
        };
        let host = host.clone();
        let owner = version.run_owner();
        let launch_config = version.launch_config.clone();
        let register_callbacks = std::mem::take(&mut queued_job.callbacks);
        let mut pending_register_job = ServiceWorkerPendingRegisterJob::new_with_options(
            queued_job.job_kind,
            register_callbacks,
            queued_job.skip_waiting_after_install,
        );
        pending_register_job.start_update();
        registration
            .pending_register_jobs
            .insert(new_version_id, pending_register_job);
        self.record_force_update_page_load_devtools_message_locked(
            state,
            new_version_id,
            host.run_identity(),
            &queued_job,
        );

        let request_client = launch_config.request_client();
        Some(ServiceWorkerQueuedLaunch {
            params: ServiceWorkerLaunchParams {
                registration_id,
                run_owner: owner,
                script_url: queued_job.script_url,
                scope_url: queued_job.scope_url,
                storage_key: queued_job.storage_key,
                document_url: launch_config.document_url,
                script_kind: queued_job.script_kind,
                request_client,
                network_policy: launch_config.network_policy,
                worker_context_runtime: launch_config.worker_context_runtime,
                broadcast_channel_top_level_site: launch_config.broadcast_channel_top_level_site,
                indexed_db_manager: launch_config.indexed_db_manager,
                storage_bucket_store: launch_config.storage_bucket_store,
                pause_evaluation_until_debugger: false,
            },
            host,
            preloaded_script: Some(preloaded_script),
        })
    }

    pub(super) fn create_installing_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        queued_job: &ServiceWorkerQueuedRegisterJob,
        allow_identical_script_update: bool,
    ) -> Option<(
        ServiceWorkerVersionId,
        ServiceWorkerRunOwner,
        ServiceWorkerVersionLaunchConfig,
        SharedRendererServiceWorkerHost,
    )> {
        let version_id = self.next_unused_version_id_locked(state);
        let owner = ServiceWorkerRunOwner::fresh(version_id);
        let registration = state.registrations.get_mut(&registration_id)?;
        registration.script_url = queued_job.script_url.clone();
        registration.scope_url = queued_job.scope_url.clone();
        registration.installing_version_id = Some(version_id);
        registration.pending_unregistration = false;
        let launch_config = ServiceWorkerVersionLaunchConfig::from_queued_register_job(queued_job);
        let host = RendererServiceWorkerHost::new_loading(&owner);
        let should_pause_on_start_for_devtools = self
            .should_pause_new_worker_on_start_for_devtools_locked(
                state,
                registration_id,
                version_id,
                &queued_job.script_url,
                &queued_job.scope_url,
            );
        state.versions.insert(
            version_id,
            ServiceWorkerVersion {
                router_rules: Vec::new(),
                id: version_id,
                registration_id,
                script_url: queued_job.script_url.clone(),
                final_script_url: None,
                main_script_resource: None,
                imported_script_resources: Default::default(),
                allow_identical_script_update,
                should_pause_on_start_for_devtools,
                script_kind: queued_job.script_kind,
                fetch_handler_existence: ServiceWorkerFetchHandlerExistence::Unknown,
                fetch_handler_type: ServiceWorkerFetchHandlerType::NoHandler,
                launch_config: launch_config.clone(),
                lifecycle_state: ServiceWorkerVersionLifecycleState::Installing,
                running_state: ServiceWorkerVersionRunningState::Starting { host: host.clone() },
                pending_start_events: VecDeque::new(),
                pending_activation_fetch_events: VecDeque::new(),
                in_flight_event_count: 0,
                run: owner.cloned_run_identity(),
                idle_timeout_token: None,
                skip_waiting_requested: false,
                last_start_error: None,
            },
        );
        state.record_target_created(
            registration_id,
            version_id,
            queued_job.script_url.clone(),
            queued_job.scope_url.clone(),
        );
        state.commit_registration_lifecycle(registration_id, |state, _| {
            state
                .registrations
                .get_mut(&registration_id)
                .unwrap()
                .update_via_cache = queued_job.update_via_cache;
        });
        Some((version_id, owner, launch_config, host))
    }

    pub(super) fn cleanup_precreated_update_check_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<LifecycleProgress> {
        if let Some(registration) = state.registrations.get_mut(&registration_id)
            && registration.installing_version_id == Some(version_id)
        {
            registration.installing_version_id = None;
            registration.pending_register_jobs.remove(&version_id);
        }
        let mut progress = vec![LifecycleProgress::ForceUpdatePageLoadCompleted(
            state.take_page_load_waiters_for_version(version_id),
        )];
        progress.extend(remove_version_and_shutdown_host_locked(state, version_id));
        progress
    }

    pub(super) fn advance_registration_job_queue_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
    ) -> Vec<LifecycleProgress> {
        let Some(registration) = state.registrations.get(&registration_id) else {
            return Vec::new();
        };
        if registration.installing_version_id.is_some()
            || state
                .pending_main_script_update_checks
                .contains_key(&registration_id)
        {
            return Vec::new();
        }
        let registration_key = registration.key();
        self.advance_registration_jobs_for_key_locked(
            state,
            &registration_key,
            Some(registration_id),
        )
    }

    fn advance_registration_jobs_for_key_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_key: &ServiceWorkerRegistrationKey,
        mut registration_id: Option<ServiceWorkerRegistrationId>,
    ) -> Vec<LifecycleProgress> {
        if state
            .job_coordinator
            .scope_waiting_for_store(registration_key)
        {
            return Vec::new();
        }
        registration_id = registration_id.filter(|id| {
            state
                .registrations
                .get(id)
                .is_some_and(|registration| !registration.pending_unregistration)
        });
        let mut progress = Vec::new();
        while let Some(queued_job) = state.job_coordinator.pop_next(registration_key) {
            match queued_job {
                ServiceWorkerQueuedJob::Register(queued_job) => {
                    let mut queued_job = *queued_job;
                    if let ServiceWorkerRegistrationJobKind::Update(expected_id) =
                        queued_job.job_kind
                        && let Err(message) = validate_and_refresh_update_job_locked(
                            state,
                            registration_id,
                            expected_id,
                            &mut queued_job,
                        )
                    {
                        progress.extend(complete_register_job_locked(
                            state,
                            queued_job,
                            Err(ServiceWorkerRegistrationError::type_error(message)),
                        ));
                        continue;
                    }
                    let registration_id = registration_id.unwrap_or_else(|| {
                        self.create_registration_for_job_locked(state, &queued_job)
                    });
                    progress.extend(self.start_validated_register_job_locked(
                        state,
                        registration_id,
                        queued_job,
                    ));
                    return progress;
                }
                ServiceWorkerQueuedJob::Unregister(mut queued_job) => {
                    let removed = registration_id
                        .and_then(|id| state.registrations.get_mut(&id))
                        .map_or(Ok(false), |registration| {
                            self.mark_registration_unregistered_locked(registration)
                        });
                    queued_job.mark_pending();
                    if matches!(removed, Ok(true))
                        && let Some(id) = registration_id.take()
                    {
                        progress.extend(
                            self.unregistration_progress_for_registration_if_ready_locked(
                                state, id,
                            ),
                        );
                    }
                    queued_job.send_all(removed);
                }
            }
        }
        progress
    }
}

fn complete_register_job_locked(
    state: &mut ServiceWorkerRuntimeState,
    job: ServiceWorkerQueuedRegisterJob,
    result: Result<ServiceWorkerRegistrationSnapshot, ServiceWorkerRegistrationError>,
) -> Vec<LifecycleProgress> {
    match result {
        Ok(snapshot) => ServiceWorkerRegisterJob::publish_locked(state, job.callbacks, snapshot),
        Err(error) => ServiceWorkerRegisterJob::send_all(job.callbacks, Err(error)),
    }
    force_update_waiter_completion_locked(state, job.force_update_page_load_waiter_ids)
        .into_iter()
        .collect()
}

fn force_update_waiter_completion_locked(
    state: &mut ServiceWorkerRuntimeState,
    waiter_ids: Vec<u64>,
) -> Option<LifecycleProgress> {
    let waiters = state.take_force_update_page_load_waiters(waiter_ids);
    (!waiters.is_empty()).then_some(LifecycleProgress::ForceUpdatePageLoadCompleted(waiters))
}

fn validate_and_refresh_update_job_locked(
    state: &ServiceWorkerRuntimeState,
    registration_id: Option<ServiceWorkerRegistrationId>,
    expected_id: ServiceWorkerRegistrationId,
    queued_job: &mut ServiceWorkerQueuedRegisterJob,
) -> Result<(), &'static str> {
    let Some(registration) = registration_id
        .filter(|id| *id == expected_id)
        .and_then(|id| state.registrations.get(&id))
    else {
        return Err(
            "Failed to update a ServiceWorkerRegistration: The registration no longer exists.",
        );
    };
    if registration.pending_unregistration {
        return Err(
            "Failed to update a ServiceWorkerRegistration: The registration is unregistering.",
        );
    }
    let Some(newest_version) = newest_worker_for_update_locked(state, registration) else {
        return Err(
            "Failed to update a ServiceWorkerRegistration: No active or waiting service worker is available.",
        );
    };
    if newest_version.script_url != queued_job.script_url {
        return Err(
            "Failed to update a ServiceWorkerRegistration: The registration script URL has changed.",
        );
    }
    // W3C Service Workers §4.3.7: Update uses the registration's current
    // updateViaCache mode and the newest worker's script type.
    queued_job.update_via_cache = registration.update_via_cache;
    queued_job.script_kind = newest_version.script_kind;
    Ok(())
}

fn main_script_update_check_cache_mode(
    update_via_cache: ServiceWorkerUpdateViaCache,
    force_bypass_cache: bool,
) -> RequestCacheMode {
    if force_bypass_cache {
        return RequestCacheMode::Validate;
    }
    match update_via_cache {
        ServiceWorkerUpdateViaCache::All => RequestCacheMode::Default,
        ServiceWorkerUpdateViaCache::Imports | ServiceWorkerUpdateViaCache::None => {
            RequestCacheMode::Validate
        }
    }
}

fn imported_script_update_check_cache_mode(
    update_via_cache: ServiceWorkerUpdateViaCache,
    force_bypass_cache: bool,
) -> RequestCacheMode {
    if force_bypass_cache {
        return RequestCacheMode::Validate;
    }
    match update_via_cache {
        ServiceWorkerUpdateViaCache::All | ServiceWorkerUpdateViaCache::Imports => {
            RequestCacheMode::Default
        }
        ServiceWorkerUpdateViaCache::None => RequestCacheMode::Validate,
    }
}

fn registration_has_installed_version_locked(
    state: &ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
) -> bool {
    let Some(registration) = state.registrations.get(&registration_id) else {
        return false;
    };
    [
        registration.waiting_version_id,
        registration.active_version_id,
    ]
    .into_iter()
    .flatten()
    .any(|version_id| {
        state.versions.get(&version_id).is_some_and(|version| {
            matches!(
                version.lifecycle_state,
                ServiceWorkerVersionLifecycleState::Installed
                    | ServiceWorkerVersionLifecycleState::Activating
                    | ServiceWorkerVersionLifecycleState::Activated
            )
        })
    })
}

pub(super) fn remove_version_and_shutdown_host_locked(
    state: &mut ServiceWorkerRuntimeState,
    version_id: ServiceWorkerVersionId,
) -> Vec<LifecycleProgress> {
    state.pending_devtools_launches.remove(&version_id);
    state
        .pending_devtools_evaluation_releases
        .remove(&version_id);
    state.record_target_destroyed(version_id);
    state
        .versions
        .remove(&version_id)
        .and_then(|mut version| version.running_state.take_host_for_shutdown())
        .map(LifecycleProgress::TerminateHost)
        .into_iter()
        .collect()
}
