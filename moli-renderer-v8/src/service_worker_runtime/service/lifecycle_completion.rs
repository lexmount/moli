use rusqlite::ErrorCode;

use super::registration_jobs::remove_version_and_shutdown_host_locked;
use super::*;

impl ServiceWorkerRuntimeService {
    pub(super) fn finish_lifecycle_event_completed(
        &self,
        completion: ServiceWorkerLifecycleCompletion,
    ) {
        self.finish_lifecycle_completion(completion, true);
    }

    pub(super) fn finish_lifecycle_completion(
        &self,
        completion: ServiceWorkerLifecycleCompletion,
        can_retry_activation_commit: bool,
    ) {
        let version_id = completion.owner.version_id();
        let run = completion.owner.cloned_run_identity();
        let (
            next_progress,
            activated_pending_fetch_events,
            activated_pending_events,
            activated_registration_id,
        ) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get(&version_id) else {
                return;
            };
            if version.run != run
                || (completion.kind == ServiceWorkerLifecycleEventKind::Activate
                    && version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activating)
            {
                return;
            }
            let registration_id = version.registration_id;
            if completion.kind == ServiceWorkerLifecycleEventKind::Activate {
                if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activating {
                    return;
                }
                let Some(registration) = state.registrations.get(&registration_id) else {
                    return;
                };
                if version.main_script_resource.is_some()
                    && let Err(error) = self.inner.resource_store.promote_version(
                        registration.key(),
                        version_id,
                        version.fetch_handler_existence,
                        version.fetch_handler_type,
                    )
                {
                    if can_retry_activation_commit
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
                        self.schedule_activation_commit_retry(completion);
                        return;
                    }
                    let message =
                        format!("could not promote persisted Service Worker version: {error:#}");
                    tracing::warn!(%message, ?version_id);
                    let (failed_starts, failed_fetches) =
                        state.commit_registration_lifecycle(registration_id, |state, change| {
                            let version = state.versions.get_mut(&version_id).unwrap();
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
                            let registration =
                                state.registrations.get_mut(&registration_id).unwrap();
                            if registration.waiting_version_id == Some(version_id) {
                                registration.waiting_version_id = None;
                            }
                            if registration.active_version_id == Some(version_id) {
                                registration.active_version_id = None;
                            }
                            (failed_starts, failed_fetches)
                        });
                    self.retire_waiting_version_resources_locked(version_id);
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
            }
            let version = state.versions.get_mut(&version_id).unwrap();
            let mut activated_pending_fetch_events = Vec::new();
            let mut activated_pending_events = Vec::new();
            let mut activated_registration_id = None;
            version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            let mut progress = match completion.kind {
                ServiceWorkerLifecycleEventKind::Install => {
                    let skip_waiting_requested = version.skip_waiting_requested;
                    let (pending_job, installing, waiting) = state
                        .registrations
                        .get_mut(&registration_id)
                        .map(|registration| {
                            (
                                registration.pending_register_jobs.remove(&version_id),
                                registration.installing_version_id,
                                registration.waiting_version_id,
                            )
                        })
                        .unwrap_or_default();
                    let stored = completion
                        .result
                        .map_err(ServiceWorkerRegistrationError::install)
                        .and_then(|()| {
                            // Persist the candidate before changing any observed slots.
                            let version = state.versions.get_mut(&version_id).unwrap();
                            let previous_state = std::mem::replace(
                                &mut version.lifecycle_state,
                                ServiceWorkerVersionLifecycleState::Installed,
                            );
                            if let Some(registration) =
                                state.registrations.get_mut(&registration_id)
                            {
                                registration.installing_version_id = None;
                                registration.waiting_version_id = Some(version_id);
                            }
                            let stored = self.store_installed_version_locked(
                                &state,
                                registration_id,
                                version_id,
                            );
                            state.versions.get_mut(&version_id).unwrap().lifecycle_state =
                                previous_state;
                            if let Some(registration) =
                                state.registrations.get_mut(&registration_id)
                            {
                                registration.installing_version_id = installing;
                                registration.waiting_version_id = waiting;
                            }
                            stored
                        });
                    if let Err(error) = stored {
                        state.commit_registration_lifecycle(registration_id, |state, change| {
                            let version = state.versions.get_mut(&version_id).unwrap();
                            change.set_worker_state(
                                version,
                                ServiceWorkerVersionLifecycleState::Redundant,
                            );
                            version.last_start_error = Some(error.message.clone());
                            if let Some(registration) =
                                state.registrations.get_mut(&registration_id)
                                && registration.installing_version_id == Some(version_id)
                            {
                                registration.installing_version_id = None;
                            }
                        });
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
                        let mut progress = Vec::new();
                        if let Some(previous) = waiting.filter(|previous| *previous != version_id) {
                            state.commit_registration_lifecycle(
                                registration_id,
                                |state, change| {
                                    if let Some(version) = state.versions.get_mut(&previous) {
                                        change.set_worker_state(
                                            version,
                                            ServiceWorkerVersionLifecycleState::Redundant,
                                        );
                                    }
                                },
                            );
                            self.retire_waiting_version_resources_locked(previous);
                            progress.extend(remove_version_and_shutdown_host_locked(
                                &mut state, previous,
                            ));
                        }
                        state.commit_registration_lifecycle(registration_id, |state, change| {
                            let version = state.versions.get_mut(&version_id).unwrap();
                            change.set_worker_state(
                                version,
                                ServiceWorkerVersionLifecycleState::Installed,
                            );
                            state.record_target_version_updated(version_id);
                            if let Some(registration) =
                                state.registrations.get_mut(&registration_id)
                            {
                                registration.installing_version_id = None;
                                registration.waiting_version_id = Some(version_id);
                            }
                        });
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
                    state.commit_registration_lifecycle(registration_id, |state, change| {
                        let version = state.versions.get_mut(&version_id).unwrap();
                        if let Err(message) = completion.result {
                            // A rejected activate waitUntil does not undo activation.
                            version.last_start_error = Some(message);
                        }
                        change.set_worker_state(
                            version,
                            ServiceWorkerVersionLifecycleState::Activated,
                        );
                        activated_pending_fetch_events =
                            version.pending_activation_fetch_events.drain(..).collect();
                        activated_pending_events = version.pending_start_events.drain(..).collect();
                        state.record_target_version_updated(version_id);
                    });
                    activated_registration_id = Some(registration_id);
                    let progress = vec![LifecycleProgress::ForceUpdatePageLoadCompleted(
                        state.take_page_load_waiters_for_version(version_id),
                    )];
                    state.publish_ready_registrations();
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
                activated_pending_events,
                activated_registration_id,
            )
        };
        self.dispatch_pending_activation_fetch_events(activated_pending_fetch_events);
        self.dispatch_started_worker_events(activated_pending_events);
        for progress in next_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(registration_id) = activated_registration_id {
            let progress = self.activation_progress_for_registration_if_ready_locked(
                &mut self.inner.state.lock(),
                registration_id,
            );
            for progress in progress {
                self.run_lifecycle_progress(progress);
            }
        }
    }

    pub(super) fn run_lifecycle_progress(&self, progress: LifecycleProgress) {
        match progress {
            LifecycleProgress::Dispatch((host, event)) => {
                self.dispatch_lifecycle_event(host, event);
            }
            LifecycleProgress::FailReplacedWorkerEvents(events) => {
                let (pending, completions) = *events;
                self.fail_pending_start_events(
                    pending,
                    "service worker was replaced by a newer active worker",
                );
                for completion in completions {
                    self.finish_fetch_event_completed(completion);
                }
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
