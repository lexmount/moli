use super::event_completion::{SyncFollowUp, fail_sync_dispatch_locked};
use super::*;

impl ServiceWorkerRuntimeService {
    #[cfg(test)]
    pub(super) fn finish_worker_start_completed(
        &self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        final_script_url: String,
    ) {
        self.finish_worker_start_completed_with_script_resource(
            version_id,
            run,
            final_script_url,
            None,
            ServiceWorkerFetchHandlerType::NotSkippable,
        );
    }

    pub(super) fn finish_worker_start_completed_with_script_resource(
        &self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        final_script_url: String,
        script_resource: Option<WorkerScriptResource>,
        fetch_handler_type: ServiceWorkerFetchHandlerType,
    ) {
        let Ok(final_script_url) = Url::parse(&final_script_url) else {
            self.finish_worker_start_failed(
                version_id,
                run,
                ServiceWorkerVersionStartFailure::Bootstrap {
                    failure: WorkerBootstrapFailure {
                        message: "service worker final script URL is invalid".to_owned(),
                        filename: final_script_url,
                        lineno: 0,
                        colno: 0,
                        event_kind: crate::worker::WorkerParentErrorEventKind::Event,
                        phase: crate::worker::WorkerErrorPhase::Bootstrap,
                        source: crate::worker::WorkerErrorSource::Runtime,
                    },
                },
            );
            return;
        };
        let loaded_main_script_resource = script_resource.is_some();
        let (lifecycle_start, pending_events) = {
            let mut state = self.inner.state.lock();
            let (registration_id, collecting_scripts, pending_events, run) = {
                let Some(version) = state.versions.get_mut(&version_id) else {
                    return;
                };
                if version.run != run {
                    return;
                }
                let collecting_scripts = version.collecting_scripts();
                let ServiceWorkerVersionRunningState::Starting { host } =
                    &mut version.running_state
                else {
                    return;
                };
                if host.version_id() != version_id || host.run_identity() != run {
                    return;
                }
                // A restart while a lifecycle write is in flight must not change its snapshot.
                if version.pending_commit.is_none() {
                    version.final_script_url = Some(final_script_url);
                    // Preserve an already-installed version's stored main script resource across
                    // restarts so an in-flight update check started during Starting does not go stale.
                    if collecting_scripts || version.main_script_resource.is_none() {
                        version.main_script_resource = script_resource;
                    }
                    version.fetch_handler_existence = match fetch_handler_type {
                        ServiceWorkerFetchHandlerType::NoHandler => {
                            ServiceWorkerFetchHandlerExistence::DoesNotExist
                        }
                        ServiceWorkerFetchHandlerType::NotSkippable
                        | ServiceWorkerFetchHandlerType::EmptyFetchHandler => {
                            ServiceWorkerFetchHandlerExistence::Exists
                        }
                    };
                    version.fetch_handler_type = fetch_handler_type;
                }
                version.last_start_error = None;
                let run = host.run_identity();
                let host = host.clone();
                version.running_state = ServiceWorkerVersionRunningState::Running { host };
                let pending_events = version.pending_start_events.drain(..).collect::<Vec<_>>();
                (
                    version.registration_id,
                    collecting_scripts,
                    pending_events,
                    run,
                )
            };
            let installing_version_is_current = state
                .registrations
                .get(&registration_id)
                .is_some_and(|registration| registration.installing_version_id == Some(version_id));
            if collecting_scripts && loaded_main_script_resource && installing_version_is_current {
                bump_registration_last_update_check_time_locked(&mut state, registration_id);
            }

            let lifecycle_start = if collecting_scripts {
                self.lifecycle_event_for_version_locked(
                    &mut state,
                    version_id,
                    ServiceWorkerLifecycleEventKind::Install,
                )
            } else {
                None
            };
            if lifecycle_start.is_some()
                && installing_version_is_current
                && let Some(pending_job) =
                    state
                        .registrations
                        .get_mut(&registration_id)
                        .and_then(|registration| {
                            registration.pending_register_jobs.get_mut(&version_id)
                        })
            {
                let callbacks = pending_job.complete_install_started();
                state.commit_registration_lifecycle(registration_id, |_, change| {
                    change.install_started = Some(callbacks);
                });
            }
            state.record_target_started(version_id, run);
            (lifecycle_start, pending_events)
        };
        if let Some(start) = lifecycle_start
            && let Some(progress) = Self::lifecycle_start_to_progress(start)
        {
            self.run_lifecycle_progress(progress);
        }
        for event in pending_events {
            match event {
                ServiceWorkerPendingStartEvent::Fetch(event) => {
                    let dispatch = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                if version.fetch_handler_existence
                                    != ServiceWorkerFetchHandlerExistence::Unknown
                                    && version.fetch_handler_type.allows_fetch_event_skip()
                                {
                                    return Some(Err(()));
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(Ok(host.clone()))
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    match dispatch {
                        Some(Ok(host)) => {
                            self.dispatch_fetch_event(host, event);
                        }
                        Some(Err(())) => {
                            self.enqueue_fetch_event_completed(ServiceWorkerFetchCompletion {
                                event_id: event.event_id,
                                owner: event.owner.clone(),
                                result: ServiceWorkerFetchResult::Fallback,
                            });
                        }
                        None => {
                            self.enqueue_fetch_event_completed(ServiceWorkerFetchCompletion {
                                event_id: event.event_id,
                                owner: event.owner.clone(),
                                result: ServiceWorkerFetchResult::Failure(
                                    "service worker fetch dispatch failed: worker did not start"
                                        .to_owned(),
                                ),
                            });
                        }
                    }
                }
                ServiceWorkerPendingStartEvent::Lifecycle(event) => {
                    let host = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(host.clone())
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    if let Some(host) = host {
                        self.dispatch_lifecycle_event(host, event);
                    } else {
                        self.enqueue_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
                            event_id: event.event_id,
                            owner: event.owner.clone(),
                            kind: event.kind,
                            result: Err(
                                "service worker lifecycle dispatch failed: worker did not start"
                                    .to_owned(),
                            ),
                        });
                    }
                }
                ServiceWorkerPendingStartEvent::Message(event) => {
                    let host = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(host.clone())
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    if let Some(host) = host {
                        self.dispatch_message_event(host, event);
                    } else {
                        self.enqueue_message_event_completed(ServiceWorkerMessageCompletion {
                            event_id: event.event_id,
                            owner: event.owner.clone(),
                            result: Err(
                                "service worker message dispatch failed: worker did not start"
                                    .to_owned(),
                            ),
                        });
                    }
                }
                ServiceWorkerPendingStartEvent::Notification(event) => {
                    let host = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(host.clone())
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    if let Some(host) = host {
                        self.dispatch_notification_event_to_host(host, event);
                    } else {
                        self.enqueue_notification_event_completed(
                            ServiceWorkerNotificationCompletion {
                                event_id: event.event_id,
                                owner: event.owner.clone(),
                                result: Err(
                                    "service worker notification dispatch failed: worker did not start"
                                        .to_owned(),
                                ),
                            },
                        );
                    }
                }
                ServiceWorkerPendingStartEvent::Push(event) => {
                    let host = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(host.clone())
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    if let Some(host) = host {
                        self.dispatch_push_event_to_host(host, event);
                    } else {
                        self.enqueue_push_event_completed(ServiceWorkerPushCompletion {
                            event_id: event.event_id,
                            owner: event.owner.clone(),
                            result: Err(
                                "service worker push dispatch failed: worker did not start"
                                    .to_owned(),
                            ),
                        });
                    }
                }
                ServiceWorkerPendingStartEvent::Sync(event) => {
                    let host = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(host.clone())
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    if let Some(host) = host {
                        self.dispatch_sync_event_to_host(host, event);
                    } else {
                        self.enqueue_sync_event_completed(ServiceWorkerSyncCompletion {
                            event_id: event.event_id,
                            registration_id: event.registration_id,
                            owner: event.owner.clone(),
                            tag: event.tag,
                            result: Err(
                                "service worker sync dispatch failed: worker did not start"
                                    .to_owned(),
                            ),
                        });
                    }
                }
                ServiceWorkerPendingStartEvent::PeriodicSync(event) => {
                    let host = {
                        let state = self.inner.state.lock();
                        state
                            .versions
                            .get(&event.owner.version_id())
                            .and_then(|version| {
                                if &version.run != event.owner.run_identity() {
                                    return None;
                                }
                                match &version.running_state {
                                    ServiceWorkerVersionRunningState::Running { host } => {
                                        Some(host.clone())
                                    }
                                    ServiceWorkerVersionRunningState::Stopped
                                    | ServiceWorkerVersionRunningState::Starting { .. } => None,
                                }
                            })
                    };
                    if let Some(host) = host {
                        self.dispatch_periodic_sync_event_to_host(host, event);
                    } else {
                        self.enqueue_periodic_sync_event_completed(
                            ServiceWorkerPeriodicSyncCompletion {
                                event_id: event.event_id,
                                registration_id: event.registration_id,
                                owner: event.owner.clone(),
                                tag: event.tag,
                                result: Err(
                                    "service worker periodic sync dispatch failed: worker did not start"
                                        .to_owned(),
                                ),
                            },
                        );
                    }
                }
            }
        }
    }

    pub(in crate::service_worker_runtime) fn finish_worker_start_identical_script_update(
        &self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        loaded_script_resource: &WorkerScriptResource,
    ) -> bool {
        let (queue_progress, force_update_page_load_waiters) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get(&version_id) else {
                return false;
            };
            if version.run != run
                || !version.collecting_scripts()
                || !version.allow_identical_script_update
            {
                return false;
            }
            let ServiceWorkerVersionRunningState::Starting { host } = &version.running_state else {
                return false;
            };
            if host.version_id() != version_id || host.run_identity() != run {
                return false;
            }
            let registration_id = version.registration_id;
            if comparison_resource_for_starting_version(&state, version).is_none_or(|resource| {
                resource.metadata.body_sha256 != loaded_script_resource.metadata.body_sha256
            }) {
                return false;
            }

            bump_registration_last_update_check_time_locked(&mut state, registration_id);
            let Some(registration) = state.registrations.get_mut(&registration_id) else {
                return false;
            };
            registration.installing_version_id = None;
            let Some(snapshot) = state
                .registrations
                .get(&registration_id)
                .map(|registration| service_worker_registration_snapshot(&state, registration))
            else {
                return false;
            };
            let force_update_page_load_waiters =
                state.take_page_load_waiters_for_version(version_id);
            if let Some(mut pending_job) = state
                .registrations
                .get_mut(&registration_id)
                .and_then(|registration| registration.pending_register_jobs.remove(&version_id))
            {
                ServiceWorkerRegisterJob::publish_locked(
                    &mut state,
                    pending_job.complete(),
                    snapshot,
                );
            }
            state.remove_version(version_id);
            let queue_progress =
                self.advance_registration_job_queue_locked(&mut state, registration_id);
            (queue_progress, force_update_page_load_waiters)
        };

        for waiter in force_update_page_load_waiters {
            let _ = waiter.send(());
        }
        for progress in queue_progress {
            self.run_lifecycle_progress(progress);
        }
        true
    }

    pub(super) fn finish_main_script_update_check_completed(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        result: ServiceWorkerScriptUpdateCheckCompletion,
    ) {
        let (launch, queue_progress) = {
            let mut state = self.inner.state.lock();
            let Some(pending_check) = state
                .pending_main_script_update_checks
                .remove(&registration_id)
            else {
                return;
            };
            let diagnostic_script_url = pending_check.queued_job.script_url.to_string();
            let diagnostic_newest_version_id = pending_check.newest_version_id;
            let record_update_check =
                |state: &mut ServiceWorkerRuntimeState,
                 result: &'static str,
                 failure_status: Option<&'static str>,
                 message: Option<String>,
                 imported_script_url: Option<String>| {
                    state.main_script_update_check_diagnostics.insert(
                        registration_id,
                        ServiceWorkerMainScriptUpdateCheckDiagnostics {
                            script_url: diagnostic_script_url.clone(),
                            newest_version_id: diagnostic_newest_version_id,
                            result,
                            failure_status,
                            message,
                            imported_script_url,
                        },
                    );
                };
            let new_version_id = pending_check.new_version_id;
            let mut queued_job = pending_check.queued_job;
            let stale_error = || {
                ServiceWorkerScriptUpdateCheckFailure::stale(
                    "service worker main script update check became stale".to_owned(),
                )
            };
            let cleanup_precreated_version = |state: &mut ServiceWorkerRuntimeState| {
                self.cleanup_precreated_update_check_version_locked(
                    state,
                    registration_id,
                    new_version_id,
                )
            };
            let reject_update = |state: &mut ServiceWorkerRuntimeState, callbacks, error| {
                let mut progress = cleanup_precreated_version(state);
                ServiceWorkerRegisterJob::send_all(callbacks, Err(error));
                progress.extend(self.advance_registration_job_queue_locked(state, registration_id));
                (None, progress)
            };
            let registration_is_current =
                state
                    .registrations
                    .get(&registration_id)
                    .is_some_and(|registration| {
                        registration
                            .waiting_version_id
                            .or(registration.active_version_id)
                            == Some(pending_check.newest_version_id)
                    });
            let newest_resource_is_current = state
                .versions
                .get(&pending_check.newest_version_id)
                .and_then(|version| version.main_script_resource.as_ref())
                .is_some_and(|resource| {
                    resource.metadata.body_sha256 == pending_check.newest_body_sha256
                });
            if !registration_is_current || !newest_resource_is_current {
                let failure = stale_error();
                let message = failure.message.clone();
                let register_error = registration_error_for_update_check_failure(failure.clone());
                record_update_check(
                    &mut state,
                    "stale",
                    Some(failure.status.as_str()),
                    Some(message.clone()),
                    None,
                );
                let callbacks = std::mem::take(&mut queued_job.callbacks);
                reject_update(&mut state, callbacks, register_error)
            } else {
                match result {
                    Err(failure) => {
                        let message = failure.message.clone();
                        let register_error =
                            registration_error_for_update_check_failure(failure.clone());
                        record_update_check(
                            &mut state,
                            "failed",
                            Some(failure.status.as_str()),
                            Some(message.clone()),
                            None,
                        );
                        let callbacks = std::mem::take(&mut queued_job.callbacks);
                        reject_update(&mut state, callbacks, register_error)
                    }
                    Ok(update_check) => {
                        let ServiceWorkerScriptUpdateCheckResult {
                            main_script,
                            change,
                        } = update_check;
                        match change {
                            ServiceWorkerScriptUpdateCheckChange::Identical => {
                                bump_registration_last_update_check_time_locked(
                                    &mut state,
                                    registration_id,
                                );
                                match self.persist_registration_options_locked(
                                    &state.registrations[&registration_id],
                                ) {
                                    Err(register_error) => {
                                        let message = register_error.message.clone();
                                        record_update_check(
                                            &mut state,
                                            "store-failed",
                                            Some("abort"),
                                            Some(message),
                                            None,
                                        );
                                        let callbacks = std::mem::take(&mut queued_job.callbacks);
                                        reject_update(&mut state, callbacks, register_error)
                                    }
                                    Ok(_) => {
                                        record_update_check(
                                            &mut state,
                                            "identical",
                                            None,
                                            None,
                                            None,
                                        );
                                        let mut queue_progress =
                                            cleanup_precreated_version(&mut state);
                                        let registration =
                                            state.registrations.get(&registration_id).expect(
                                                "current update check registration should exist",
                                            );
                                        let snapshot = service_worker_registration_snapshot(
                                            &state,
                                            registration,
                                        );
                                        let callbacks = std::mem::take(&mut queued_job.callbacks);
                                        ServiceWorkerRegisterJob::publish_locked(
                                            &mut state, callbacks, snapshot,
                                        );
                                        queue_progress.extend(
                                            self.advance_registration_job_queue_locked(
                                                &mut state,
                                                registration_id,
                                            ),
                                        );
                                        (None, queue_progress)
                                    }
                                }
                            }
                            ServiceWorkerScriptUpdateCheckChange::ScriptComparisonSkipped
                            | ServiceWorkerScriptUpdateCheckChange::MainScriptDifferent
                            | ServiceWorkerScriptUpdateCheckChange::ImportedScriptDifferent {
                                ..
                            } => {
                                let imported_script_url = match &change {
                                    ServiceWorkerScriptUpdateCheckChange::ImportedScriptDifferent {
                                        script_url,
                                    } => Some(script_url.to_string()),
                                    ServiceWorkerScriptUpdateCheckChange::ScriptComparisonSkipped
                                    | ServiceWorkerScriptUpdateCheckChange::MainScriptDifferent
                                    | ServiceWorkerScriptUpdateCheckChange::Identical => None,
                                };
                                let result = match change {
                                    ServiceWorkerScriptUpdateCheckChange::MainScriptDifferent => {
                                        "main-script-different"
                                    }
                                    ServiceWorkerScriptUpdateCheckChange::ScriptComparisonSkipped => {
                                        "script-comparison-skipped"
                                    }
                                    ServiceWorkerScriptUpdateCheckChange::ImportedScriptDifferent {
                                        ..
                                    } => "imported-script-different",
                                    ServiceWorkerScriptUpdateCheckChange::Identical => {
                                        unreachable!("identical update check handled above")
                                    }
                                };
                                bump_registration_last_update_check_time_locked(
                                    &mut state,
                                    registration_id,
                                );
                                match self.persist_registration_options_locked(
                                    &state.registrations[&registration_id],
                                ) {
                                    Err(register_error) => {
                                        let message = register_error.message.clone();
                                        record_update_check(
                                            &mut state,
                                            "store-failed",
                                            Some("abort"),
                                            Some(message),
                                            imported_script_url,
                                        );
                                        let callbacks = std::mem::take(&mut queued_job.callbacks);
                                        reject_update(&mut state, callbacks, register_error)
                                    }
                                    Ok(_) => {
                                        record_update_check(
                                            &mut state,
                                            result,
                                            None,
                                            None,
                                            imported_script_url,
                                        );
                                        let callbacks_if_failed = queued_job.callbacks.clone();
                                        let launch = self
                                            .start_precreated_queued_registration_with_preloaded_script(
                                                &mut state,
                                                registration_id,
                                                new_version_id,
                                                queued_job,
                                                main_script,
                                            );
                                        if launch.is_some() {
                                            (launch, Vec::new())
                                        } else {
                                            let failure = stale_error();
                                            let message = failure.message.clone();
                                            let register_error =
                                                registration_error_for_update_check_failure(
                                                    failure.clone(),
                                                );
                                            record_update_check(
                                                &mut state,
                                                "stale",
                                                Some(failure.status.as_str()),
                                                Some(message.clone()),
                                                None,
                                            );
                                            reject_update(
                                                &mut state,
                                                callbacks_if_failed,
                                                register_error,
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        };

        if let Some(launch) = launch {
            self.start_queued_launch(launch);
        }
        for progress in queue_progress {
            self.run_lifecycle_progress(progress);
        }
    }

    pub(super) fn finish_imported_script_loaded(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        resource: WorkerScriptResource,
    ) {
        let mut state = self.inner.state.lock();
        let Some(version) = state.versions.get_mut(&version_id) else {
            return;
        };
        if version.registration_id != registration_id
            || version.run != run
            || !version.collecting_scripts()
        {
            return;
        }
        version
            .imported_script_resources
            .insert(resource.metadata.request_url.to_string(), resource);
    }

    pub(super) fn finish_worker_start_failed(
        &self,
        version_id: ServiceWorkerVersionId,
        run: RendererServiceWorkerRunIdentity,
        failure: ServiceWorkerVersionStartFailure,
    ) {
        let message = failure.to_diagnostic_message();
        let register_error = registration_error_for_start_failure(&failure, message.clone());
        let owner = ServiceWorkerRunOwner::new(version_id, run.clone());

        // While the version still counts as starting, no event can replace the run
        // that has to settle its activate event.
        self.fail_lifecycle_event(&owner, ServiceWorkerLifecycleEventKind::Activate, &message);

        let (queue_progress, open_events, force_update_page_load_waiters) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&version_id) else {
                return;
            };
            if version.run != run {
                return;
            }
            let should_apply = match &version.running_state {
                ServiceWorkerVersionRunningState::Starting { host }
                | ServiceWorkerVersionRunningState::Running { host } => {
                    host.version_id() == version_id && host.run_identity() == run
                }
                ServiceWorkerVersionRunningState::Stopped => false,
            };
            if !should_apply {
                return;
            }
            let previous = std::mem::replace(
                &mut version.running_state,
                ServiceWorkerVersionRunningState::Stopped,
            );
            let target_run = previous.into_host().map(|host| {
                let run = host.run_identity();
                host.terminate_without_join();
                run
            });
            let has_pending_commit = version.pending_commit.is_some();
            let registration_id = version.registration_id;
            let failed_installing_version =
                version.lifecycle_state == ServiceWorkerVersionLifecycleState::Installing;
            let open_events = take_open_events_locked(&mut state, &owner, &message);
            if has_pending_commit && failed_installing_version {
                if let Some(run) = target_run {
                    state.record_target_stopped(version_id, run, "start_failed");
                }
                drop(state);
                self.fail_open_events(open_events, &message);
                return;
            }
            let (completion, force_update_page_load_waiters) =
                state.commit_registration_lifecycle(registration_id, |state, change| {
                    let completion =
                        state
                            .registrations
                            .get_mut(&registration_id)
                            .and_then(|registration| {
                                let completion = registration
                                    .pending_register_jobs
                                    .remove(&version_id)
                                    .map(|mut pending_job| pending_job.abort_before_install());
                                if registration.installing_version_id == Some(version_id) {
                                    registration.installing_version_id = None;
                                }
                                completion
                            });
                    let waiters = if failed_installing_version {
                        let version = state.versions.get_mut(&version_id).unwrap();
                        change.set_worker_state(
                            version,
                            ServiceWorkerVersionLifecycleState::Redundant,
                        );
                        state.remove_version(version_id);
                        state.take_page_load_waiters_for_version(version_id)
                    } else {
                        if let Some(run) = target_run {
                            state.record_target_stopped(version_id, run, "start_failed");
                        }
                        Vec::new()
                    };
                    (completion, waiters)
                });
            if let Some(callbacks) = completion {
                ServiceWorkerRegisterJob::send_all(callbacks, Err(register_error));
            }
            let mut queue_progress =
                self.advance_registration_job_queue_locked(&mut state, registration_id);
            if failed_installing_version {
                prune_empty_registration_after_start_failure_locked(&mut state, registration_id);
            } else if state.versions.contains_key(&version_id) {
                queue_progress.extend(self.progress_after_event_locked(&mut state, version_id));
            }
            (queue_progress, open_events, force_update_page_load_waiters)
        };
        for waiter in force_update_page_load_waiters {
            let _ = waiter.send(());
        }
        self.fail_open_events(open_events, &message);
        for progress in queue_progress {
            self.run_lifecycle_progress(progress);
        }
    }

    /// The worker has closed on its own, so its open events get no completion.
    /// The next event starts it again.
    pub(super) fn finish_worker_out_of_memory(&self, owner: ServiceWorkerRunOwner) {
        const MESSAGE: &str = "service worker ran out of memory";
        let version_id = owner.version_id();

        // While the version still counts as running, no event can replace the run
        // that has to settle its install or activate event.
        self.fail_open_lifecycle_event(&owner, MESSAGE);

        let (host, open_events, progress) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&version_id) else {
                return;
            };
            if &version.run != owner.run_identity() {
                return;
            }
            let ServiceWorkerVersionRunningState::Running { host } = &version.running_state else {
                return;
            };

            let host = host.clone();
            version.running_state = ServiceWorkerVersionRunningState::Stopped;
            version.idle_timeout_token = None;
            state.record_target_stopped(version_id, owner.cloned_run_identity(), "out_of_memory");

            let open_events = take_open_events_locked(&mut state, &owner, MESSAGE);
            let progress = self.progress_after_event_locked(&mut state, version_id);
            (host, open_events, progress)
        };

        host.terminate_without_join();
        self.fail_open_events(open_events, MESSAGE);
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
    }

    fn fail_open_events(&self, open_events: OpenServiceWorkerEvents, message: &str) {
        for job in open_events.fetch_jobs {
            if open_events.observe_network {
                self.enqueue_target_fetch_diagnostic(
                    &job,
                    &ServiceWorkerFetchResult::Failure(message.to_owned()),
                );
            }
            if job.body_transfer.is_some() {
                // A keepalive fetch can go on sending the body without its worker.
                job.cancel_handle.cancel();
            }
            self.complete_fetch_with_failure(job, message.to_owned());
        }
        for follow_up in open_events.sync_follow_ups {
            self.run_sync_follow_up(follow_up);
        }
        for (scope_url, tag) in open_events.periodic_sync_refires {
            let _ = self.dispatch_periodic_sync_for_scope(&scope_url, &tag);
        }
    }

    fn fail_open_lifecycle_event(&self, owner: &ServiceWorkerRunOwner, message: &str) {
        let kind = {
            let state = self.inner.state.lock();
            let Some(version) = state.versions.get(&owner.version_id()) else {
                return;
            };
            if !matches!(
                version.running_state,
                ServiceWorkerVersionRunningState::Running { .. }
            ) {
                return;
            }

            match version.lifecycle_state {
                ServiceWorkerVersionLifecycleState::Installing => {
                    ServiceWorkerLifecycleEventKind::Install
                }
                ServiceWorkerVersionLifecycleState::Activating => {
                    ServiceWorkerLifecycleEventKind::Activate
                }
                ServiceWorkerVersionLifecycleState::Installed
                | ServiceWorkerVersionLifecycleState::Activated
                | ServiceWorkerVersionLifecycleState::Redundant => return,
            }
        };

        self.fail_lifecycle_event(owner, kind, message);
    }

    /// Does nothing if the version is not in the phase of this event.
    fn fail_lifecycle_event(
        &self,
        owner: &ServiceWorkerRunOwner,
        kind: ServiceWorkerLifecycleEventKind,
        message: &str,
    ) {
        self.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(
                self.inner.next_event_id.fetch_add(1, Ordering::Relaxed),
            ),
            owner: owner.clone(),
            kind,
            result: Err(message.to_owned()),
        });
    }

    pub(super) fn finish_worker_idle_timeout(&self, timeout: ServiceWorkerIdleTimeout) {
        let version_id = timeout.owner.version_id();
        let host = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get(&version_id) else {
                return;
            };
            if &version.run != timeout.owner.run_identity()
                || version.idle_timeout_token.as_ref() != Some(&timeout.token)
                || version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activated
                || version.has_pending_events()
            {
                return;
            }
            let registration_id = version.registration_id;
            let ServiceWorkerVersionRunningState::Running { host } = &version.running_state else {
                return;
            };
            if !host.has_running_worker() {
                return;
            }
            if !state
                .registrations
                .get(&registration_id)
                .is_some_and(|registration| registration.active_version_id == Some(version_id))
            {
                return;
            }
            let Some(version) = state.versions.get_mut(&version_id) else {
                return;
            };
            let ServiceWorkerVersionRunningState::Running { host } = &version.running_state else {
                return;
            };
            if !host.has_running_worker() {
                return;
            }
            version.idle_timeout_token = None;
            let host = version.running_state.take_host_for_shutdown();
            if let Some(host) = &host {
                state.record_target_stopped(version_id, host.run_identity(), "idle_timeout");
            }
            host
        };
        if let Some(host) = host {
            host.terminate_without_join();
        }
    }
}

/// Work that a stopped run leaves behind, detached from the runtime state.
#[derive(Default)]
struct OpenServiceWorkerEvents {
    fetch_jobs: Vec<ServiceWorkerFetchJob>,
    observe_network: bool,
    sync_follow_ups: Vec<SyncFollowUp>,
    periodic_sync_refires: Vec<(Url, String)>,
}

/// Call this under the same lock that stops the version. The next event can give
/// it a new run, and then no completion for the old run is accepted any more.
fn take_open_events_locked(
    state: &mut ServiceWorkerRuntimeState,
    owner: &ServiceWorkerRunOwner,
    message: &str,
) -> OpenServiceWorkerEvents {
    let version_id = owner.version_id();
    let Some(version) = state.versions.get_mut(&version_id) else {
        return Default::default();
    };
    let registration_id = version.registration_id;
    version.pending_start_events.clear();
    version.in_flight_event_count = usize::from(version.pending_commit.is_some());
    version.last_start_error = Some(message.to_owned());

    let mut open_events = OpenServiceWorkerEvents {
        fetch_jobs: state
            .pending_fetch_jobs
            .extract_if(|_, job| job.is_bound_to_owner(owner))
            .map(|(_, job)| job)
            .collect(),
        observe_network: state.target_network_enabled(version_id),
        ..Default::default()
    };
    let Some(scope_url) = state
        .registrations
        .get(&registration_id)
        .filter(|registration| registration.active_version_id == Some(version_id))
        .map(|registration| registration.scope_url.clone())
    else {
        return open_events;
    };

    let mut open_syncs = state
        .sync_registrations
        .iter()
        .filter(|((id, _), _)| *id == registration_id)
        .filter_map(|(key, record)| Some((record.dispatch_state.active_event_id()?, key.clone())))
        .collect::<Vec<_>>();
    open_syncs.sort_unstable_by_key(|(event_id, _)| event_id.0);
    open_events.sync_follow_ups = open_syncs
        .into_iter()
        .filter_map(|(event_id, key)| fail_sync_dispatch_locked(state, &key, event_id))
        .collect();

    for ((id, tag), record) in &mut state.periodic_sync_registrations {
        if *id != registration_id {
            continue;
        }
        let Some(event_id) = record.dispatch_state.active_event_id() else {
            continue;
        };

        if let Some(version) = state.versions.get_mut(&version_id) {
            version.last_start_error = Some(format!("periodicsync `{tag}` failed: {message}"));
        }
        if record.finish_active_dispatch(event_id) == Some(true) {
            open_events
                .periodic_sync_refires
                .push((scope_url.clone(), tag.clone()));
        }
    }

    open_events
}

fn registration_error_for_update_check_failure(
    failure: ServiceWorkerScriptUpdateCheckFailure,
) -> ServiceWorkerRegistrationError {
    match failure.status {
        ServiceWorkerScriptUpdateCheckFailureStatus::ScriptLoadFailed => {
            registration_error_for_script_load_failure(failure.message)
        }
        ServiceWorkerScriptUpdateCheckFailureStatus::Internal => {
            ServiceWorkerRegistrationError::unknown(failure.message)
        }
        ServiceWorkerScriptUpdateCheckFailureStatus::Stale => {
            ServiceWorkerRegistrationError::abort(failure.message)
        }
    }
}

fn registration_error_for_script_load_failure(message: String) -> ServiceWorkerRegistrationError {
    let normalized = message.to_ascii_lowercase();
    if normalized.contains("returned 404") {
        return ServiceWorkerRegistrationError::new(
            crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::NotFound,
            message,
        );
    }
    if normalized.contains("cross-origin")
        || normalized.contains("service-worker-allowed")
        || normalized.contains("not under the max scope allowed")
        || normalized.contains("disallowed escape")
    {
        return ServiceWorkerRegistrationError::new(
            crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Security,
            message,
        );
    }
    if normalized.contains("failed to load service worker script")
        || normalized.contains("network loader not available")
        || normalized.contains("http request")
    {
        return ServiceWorkerRegistrationError::network(message);
    }
    ServiceWorkerRegistrationError::type_error(message)
}

fn registration_error_for_start_failure(
    failure: &ServiceWorkerVersionStartFailure,
    message: String,
) -> ServiceWorkerRegistrationError {
    match failure {
        ServiceWorkerVersionStartFailure::HostThreadSpawn { .. } => {
            ServiceWorkerRegistrationError::type_error(message)
        }
        ServiceWorkerVersionStartFailure::ScriptLoad { .. } => {
            registration_error_for_script_load_failure(message)
        }
        ServiceWorkerVersionStartFailure::Bootstrap { .. } => ServiceWorkerRegistrationError::new(
            crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::ScriptEvaluateFailed,
            message,
        ),
        ServiceWorkerVersionStartFailure::BootstrapChannelClosed => {
            ServiceWorkerRegistrationError::unknown(message)
        }
    }
}

fn prune_empty_registration_after_start_failure_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
) {
    let should_remove = state
        .registrations
        .get(&registration_id)
        .is_some_and(|registration| {
            if registration.installing_version_id.is_some()
                || registration.waiting_version_id.is_some()
                || registration.active_version_id.is_some()
                || registration.pending_unregistration
                || !registration.pending_register_jobs.is_empty()
                || !registration.controlled_client_ids.is_empty()
            {
                return false;
            }
            let registration_key = registration.key();
            state
                .job_coordinator
                .queued_register_job_count(&registration_key)
                == 0
                && state
                    .job_coordinator
                    .queued_unregistration_job_count(&registration_key)
                    == 0
        });
    if should_remove {
        state.remove_registration(registration_id);
    }
}
