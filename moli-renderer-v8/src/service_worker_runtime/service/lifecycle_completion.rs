use rusqlite::ErrorCode;

use super::*;
use crate::service_worker_runtime::resource_store::LifecycleWrite;

impl ServiceWorkerRuntimeService {
    pub(super) fn finish_lifecycle_event_completed(
        &self,
        completion: ServiceWorkerLifecycleCompletion,
    ) {
        self.finish_lifecycle_completion(completion, LifecycleStep::Event);
    }

    pub(super) fn finish_lifecycle_completion(
        &self,
        completion: ServiceWorkerLifecycleCompletion,
        step: LifecycleStep,
    ) {
        let version_id = completion.owner.version_id();
        let (
            next_progress,
            activated_pending_fetch_events,
            failed_replaced_pending_events,
            failed_replaced_fetch_completions,
        ) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get(&version_id) else {
                return;
            };
            let registration_id = version.registration_id;
            let installing = completion.kind == ServiceWorkerLifecycleEventKind::Install;
            // Only the JS result belongs to a run. A restart cannot undo an admitted
            // write or take ownership of its completion (including the delayed retry).
            let current = match &step {
                LifecycleStep::Event => {
                    &version.run == completion.owner.run_identity()
                        && version.pending_commit.is_none()
                }
                LifecycleStep::Persisted {
                    registration_id: owner,
                    ..
                }
                | LifecycleStep::RetryActivation(owner) => {
                    *owner == registration_id && version.pending_commit == Some(completion.event_id)
                }
            };
            if !current {
                return;
            }
            let registration = state.registrations.get(&registration_id);
            let Some(registration) = registration.filter(|registration| {
                if installing {
                    version.lifecycle_state == ServiceWorkerVersionLifecycleState::Installing
                        && registration.installing_version_id == Some(version_id)
                } else {
                    version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating
                }
            }) else {
                state
                    .versions
                    .get_mut(&version_id)
                    .unwrap()
                    .cancel_pending_commit();
                return;
            };

            let retry = matches!(
                step,
                LifecycleStep::RetryActivation(_) | LifecycleStep::Persisted { retry: true, .. }
            );
            let commit = if let LifecycleStep::Persisted { result, .. } = step {
                result
            } else {
                let write = if installing {
                    completion
                        .result
                        .is_ok()
                        .then(|| {
                            registration_store::stored_registration_from_state_locked(
                                &state,
                                registration_id,
                                version_id,
                            )
                        })
                        .flatten()
                        .map(|record| LifecycleWrite::Install(Box::new(record)))
                } else {
                    version
                        .main_script_resource
                        .is_some()
                        .then(|| LifecycleWrite::Promote {
                            key: registration.key(),
                            version_id,
                            fetch_handler_existence: version.fetch_handler_existence,
                            fetch_handler_type: version.fetch_handler_type,
                        })
                };
                if let Some(write) = write {
                    // Freeze the script set in the same critical section as the snapshot.
                    state.versions.get_mut(&version_id).unwrap().pending_commit =
                        Some(completion.event_id);
                    let weak = self.downgrade();
                    let pending = completion.clone();
                    match self
                        .inner
                        .resource_store
                        .enqueue_lifecycle_write(write, move |result| {
                            if let Some(service) = weak.upgrade() {
                                service.enqueue_lifecycle_completion(
                                    pending,
                                    LifecycleStep::Persisted {
                                        registration_id,
                                        result,
                                        retry,
                                    },
                                );
                            }
                        }) {
                        Ok(()) => return,
                        Err(error) => Err(error),
                    }
                } else {
                    Ok(())
                }
            };
            let mut install_result = Ok(());
            if installing {
                install_result = commit
                    .map_err(registration_store::registration_error_for_resource_store_failure);
            } else if let Err(error) = commit {
                if !retry
                    && matches!(
                        error
                            .downcast_ref::<rusqlite::Error>()
                            .and_then(rusqlite::Error::sqlite_error_code),
                        Some(
                            ErrorCode::DatabaseBusy
                                | ErrorCode::DatabaseLocked
                                | ErrorCode::DiskFull
                                | ErrorCode::SystemIoFailure
                        )
                    )
                {
                    tracing::warn!(%error, ?version_id, "retrying Service Worker activation commit");
                    drop(state);
                    self.schedule_activation_commit_retry(registration_id, completion);
                    return;
                }
                let message =
                    format!("could not promote persisted Service Worker version: {error:#}");
                tracing::warn!(%message, ?version_id);
                let (failed_starts, failed_fetches) =
                    state.commit_registration_lifecycle(registration_id, |state, change| {
                        let version = state.versions.get_mut(&version_id).unwrap();
                        version.pending_commit = None;
                        change.set_worker_state(
                            version,
                            ServiceWorkerVersionLifecycleState::Redundant,
                        );
                        version.last_start_error = Some(message.clone());
                        version.in_flight_event_count =
                            version.in_flight_event_count.saturating_sub(1);
                        let failed_starts = version.pending_start_events.drain(..).collect();
                        let failed_fetches =
                            version.pending_activation_fetch_events.drain(..).collect();
                        let registration = state.registrations.get_mut(&registration_id).unwrap();
                        if registration.waiting_version_id == Some(version_id) {
                            registration.waiting_version_id = None;
                        }
                        (failed_starts, failed_fetches)
                    });
                self.retire_version_resources(version_id);
                let mut progress = vec![LifecycleProgress::ForceUpdatePageLoadCompleted(
                    state.take_page_load_waiters_for_version(version_id),
                )];
                progress.extend(self.cleanup_failed_version_locked(
                    &mut state,
                    registration_id,
                    version_id,
                ));
                progress.extend(
                    self.unregistration_progress_for_registration_if_ready_locked(
                        &mut state,
                        registration_id,
                    ),
                );
                progress.extend(self.activation_progress_for_registration_if_ready_locked(
                    &mut state,
                    registration_id,
                ));
                drop(state);
                self.fail_pending_start_events(failed_starts, &message);
                self.dispatch_pending_activation_fetch_events(failed_fetches);
                for progress in progress {
                    self.run_lifecycle_progress(progress);
                }
                return;
            }
            let version = state.versions.get_mut(&version_id).unwrap();
            version.pending_commit = None;
            let mut activated_pending_fetch_events = Vec::new();
            let mut failed_replaced_pending_events = Vec::new();
            let mut failed_replaced_fetch_completions = Vec::new();
            version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            let mut progress = match completion.kind {
                ServiceWorkerLifecycleEventKind::Install => {
                    let skip_waiting_requested = version.skip_waiting_requested;
                    let (pending_job, result) =
                        state.commit_registration_lifecycle(registration_id, |state, change| {
                            let pending_job = state
                                .registrations
                                .get_mut(&registration_id)
                                .and_then(|registration| {
                                    registration.installing_version_id = None;
                                    registration.pending_register_jobs.remove(&version_id)
                                });
                            let result = completion
                                .result
                                .map_err(ServiceWorkerRegistrationError::install)
                                .and(install_result)
                                .map(|()| {
                                    let version = state.versions.get_mut(&version_id).unwrap();
                                    change.set_worker_state(
                                        version,
                                        ServiceWorkerVersionLifecycleState::Installed,
                                    );
                                    state.record_target_version_updated(version_id);
                                    let previous_waiting_version_id = state
                                        .registrations
                                        .get_mut(&registration_id)
                                        .and_then(|registration| {
                                            registration.waiting_version_id.replace(version_id)
                                        });
                                    let previous = previous_waiting_version_id?;
                                    let version = state.versions.get_mut(&previous)?;
                                    if version.lifecycle_state
                                        != ServiceWorkerVersionLifecycleState::Installed
                                    {
                                        return None;
                                    }
                                    change.set_worker_state(
                                        version,
                                        ServiceWorkerVersionLifecycleState::Redundant,
                                    );
                                    Some(previous)
                                });
                            if let Err(error) = &result {
                                let version = state.versions.get_mut(&version_id).unwrap();
                                change.set_worker_state(
                                    version,
                                    ServiceWorkerVersionLifecycleState::Redundant,
                                );
                                version.last_start_error = Some(error.message.clone());
                            }
                            (pending_job, result)
                        });
                    if let Err(error) = result {
                        if let Some(mut pending_job) = pending_job {
                            ServiceWorkerRegisterJob::send_all(pending_job.complete(), Err(error));
                        }
                        let mut progress = vec![LifecycleProgress::ForceUpdatePageLoadCompleted(
                            state.take_page_load_waiters_for_version(version_id),
                        )];
                        progress.extend(self.cleanup_failed_version_locked(
                            &mut state,
                            registration_id,
                            version_id,
                        ));
                        progress
                    } else {
                        let should_skip_waiting = skip_waiting_requested
                            || pending_job
                                .as_ref()
                                .is_some_and(|job| job.skip_waiting_after_install());
                        if let Some(mut job) = pending_job
                            && let Some(registration) = state.registrations.get(&registration_id)
                        {
                            let callbacks = job.complete();
                            if !callbacks.is_empty() {
                                let snapshot =
                                    service_worker_registration_snapshot(&state, registration);
                                ServiceWorkerRegisterJob::publish_locked(
                                    &mut state, callbacks, snapshot,
                                );
                            }
                        }
                        if should_skip_waiting
                            && let Some(version) = state.versions.get_mut(&version_id)
                        {
                            version.skip_waiting_requested = true;
                        }
                        let mut progress = Vec::new();
                        if let Ok(Some(retired)) = result {
                            self.retire_version_resources(retired);
                            progress.extend(
                                super::registration_jobs::remove_version_and_shutdown_host_locked(
                                    &mut state, retired,
                                ),
                            );
                        }
                        progress.extend(self.activation_progress_for_registration_if_ready_locked(
                            &mut state,
                            registration_id,
                        ));
                        progress.extend(
                            self.advance_registration_job_queue_locked(&mut state, registration_id),
                        );
                        progress
                    }
                }
                ServiceWorkerLifecycleEventKind::Activate => {
                    let should_claim_clients = version.clients_claim_requested;
                    let (mut progress, retired) =
                        state.commit_registration_lifecycle(registration_id, |state, change| {
                            let version = state.versions.get_mut(&version_id).unwrap();
                            if let Err(message) = completion.result {
                                // A rejected activate waitUntil is an error, and activation still commits.
                                version.last_start_error = Some(message);
                            }
                            change.set_worker_state(
                                version,
                                ServiceWorkerVersionLifecycleState::Activated,
                            );
                            activated_pending_fetch_events =
                                version.pending_activation_fetch_events.drain(..).collect();
                            state.record_target_version_updated(version_id);
                            let registration =
                                state.registrations.get_mut(&registration_id).unwrap();
                            if registration.installing_version_id == Some(version_id) {
                                registration.installing_version_id = None;
                            }
                            if registration.waiting_version_id == Some(version_id) {
                                registration.waiting_version_id = None;
                            }
                            let previous_active_version_id = registration
                                .active_version_id
                                .replace(version_id)
                                .filter(|previous| *previous != version_id);
                            let mut progress = Vec::new();
                            let mut previous_target_cleanup = None;
                            if let Some(previous_active_version_id) = previous_active_version_id
                                && let Some(previous_version) =
                                    state.versions.get_mut(&previous_active_version_id)
                            {
                                change.set_worker_state(
                                    previous_version,
                                    ServiceWorkerVersionLifecycleState::Redundant,
                                );
                                previous_version.skip_waiting_requested = false;
                                let previous_owner = previous_version.run_owner();
                                failed_replaced_pending_events =
                                    previous_version.pending_start_events.drain(..).collect();
                                let failed_replaced_activation_fetch_events = previous_version
                                    .pending_activation_fetch_events
                                    .drain(..)
                                    .collect::<Vec<_>>();
                                let previous_host =
                                    previous_version.running_state.take_host_for_shutdown();
                                let previous_host_run =
                                    previous_host.as_ref().map(|host| host.run_identity());
                                if let Some(host) = previous_host {
                                    progress.push(LifecycleProgress::TerminateHost(host));
                                }
                                previous_target_cleanup =
                                    Some((previous_active_version_id, previous_host_run));
                                let pending_start_fetch_event_ids = failed_replaced_pending_events
                                    .iter()
                                    .filter_map(|event| match event {
                                        ServiceWorkerPendingStartEvent::Fetch(event) => {
                                            Some(event.event_id)
                                        }
                                        _ => None,
                                    })
                                    .collect::<HashSet<_>>();
                                let pending_activation_fetch_event_ids =
                                    failed_replaced_activation_fetch_events
                                        .iter()
                                        .map(|event| event.event_id)
                                        .collect::<HashSet<_>>();
                                failed_replaced_fetch_completions = state
                                    .pending_fetch_jobs
                                    .iter()
                                    .filter(|(event_id, job)| {
                                        job.is_bound_to_owner(&previous_owner)
                                            && !pending_start_fetch_event_ids.contains(event_id)
                                            && !pending_activation_fetch_event_ids
                                                .contains(event_id)
                                    })
                                    .map(|(event_id, job)| ServiceWorkerFetchCompletion {
                                        event_id: *event_id,
                                        owner: ServiceWorkerRunOwner::new(
                                            job.version_id(),
                                            job.run_identity().clone(),
                                        ),
                                        result: ServiceWorkerFetchResult::Failure(
                                            "service worker was replaced by a newer active worker"
                                                .to_owned(),
                                        ),
                                    })
                                    .collect();
                                failed_replaced_fetch_completions.extend(
                                    failed_replaced_activation_fetch_events.into_iter().map(
                                        |event| {
                                            ServiceWorkerFetchCompletion {
                                    event_id: event.event_id,
                                    owner: event.owner,
                                    result: ServiceWorkerFetchResult::Failure(
                                        "service worker was replaced by a newer active worker"
                                            .to_owned(),
                                    ),
                                }
                                        },
                                    ),
                                );
                            }
                            if let Some((previous_active_version_id, previous_run)) =
                                previous_target_cleanup
                            {
                                if let Some(run) = previous_run {
                                    state.record_target_stopped(
                                        previous_active_version_id,
                                        run,
                                        "replaced_by_newer_active_worker",
                                    );
                                }
                                state.record_target_destroyed(previous_active_version_id);
                            }
                            change.replace_controller = previous_active_version_id.is_some();
                            (progress, previous_active_version_id)
                        });
                    if let Some(retired) = retired {
                        self.retire_version_resources(retired);
                    }
                    progress.push(LifecycleProgress::ForceUpdatePageLoadCompleted(
                        state.take_page_load_waiters_for_version(version_id),
                    ));
                    if should_claim_clients {
                        for changed_registration_id in
                            claim_live_scope_clients_locked(&mut state, registration_id)
                        {
                            if state
                                .registrations
                                .get(&changed_registration_id)
                                .is_some_and(|registration| registration.pending_unregistration)
                            {
                                progress.extend(
                                    self.unregistration_progress_for_registration_if_ready_locked(
                                        &mut state,
                                        changed_registration_id,
                                    ),
                                );
                            } else {
                                progress.extend(
                                    self.activation_progress_for_registration_if_ready_locked(
                                        &mut state,
                                        changed_registration_id,
                                    ),
                                );
                            }
                        }
                    }
                    state.publish_ready_registrations();
                    progress.extend(self.activation_progress_for_registration_if_ready_locked(
                        &mut state,
                        registration_id,
                    ));
                    progress
                }
            };
            let unregistration_progress =
                self.unregistration_progress_for_version_if_ready_locked(&mut state, version_id);
            if unregistration_progress.is_empty() {
                if let Some(idle_timeout) =
                    self.maybe_schedule_idle_timeout_locked(&mut state, version_id)
                {
                    progress.push(LifecycleProgress::ScheduleIdleTimeout(idle_timeout));
                }
            } else {
                progress.extend(unregistration_progress);
            }
            (
                progress,
                activated_pending_fetch_events,
                failed_replaced_pending_events,
                failed_replaced_fetch_completions,
            )
        };
        self.fail_pending_start_events(
            failed_replaced_pending_events,
            "service worker was replaced by a newer active worker",
        );
        for completion in failed_replaced_fetch_completions {
            self.finish_fetch_event_completed(completion);
        }
        self.dispatch_pending_activation_fetch_events(activated_pending_fetch_events);
        for progress in next_progress {
            self.run_lifecycle_progress(progress);
        }
    }

    pub(super) fn run_lifecycle_progress(&self, progress: LifecycleProgress) {
        match progress {
            LifecycleProgress::Dispatch((host, event)) => {
                self.dispatch_lifecycle_event(host, event);
            }
            LifecycleProgress::TerminateHost(host) => {
                host.terminate_without_join();
            }
            LifecycleProgress::ScheduleIdleTimeout(idle_timeout) => {
                self.schedule_idle_timeout(idle_timeout);
            }
            LifecycleProgress::ForceUpdatePageLoadCompleted(waiters) => {
                for waiter in waiters {
                    let _ = waiter.send(());
                }
            }
            LifecycleProgress::FetchFailed(progress) => {
                let (job, message) = *progress;
                self.complete_fetch_with_failure(job, message);
            }
            LifecycleProgress::StartWorker(launch) => {
                self.start_queued_launch(*launch);
            }
            LifecycleProgress::LookupRegistration(key) => {
                self.enqueue_registration_lookup(RegistrationLookup::Register(key));
            }
            LifecycleProgress::StartMainScriptUpdateCheck(update_check) => {
                let (registration_id, load_params) = *update_check;
                self.start_main_script_update_check(registration_id, load_params);
            }
        }
    }
}
