use parking_lot::MutexGuard;
use rusqlite::ErrorCode;

use super::registration_jobs::remove_version_and_shutdown_host_locked;
use super::*;
use crate::service_worker_runtime::resource_store::LifecycleWrite;

/// Once accepted, neither the write nor a delayed retry belongs to a worker run.
#[derive(Clone, Debug)]
pub(super) struct LifecycleCommit {
    registration_id: ServiceWorkerRegistrationId,
    version_id: ServiceWorkerVersionId,
    event_id: ServiceWorkerEventId,
    transition: LifecycleTransition,
    retry: bool,
}

#[derive(Clone, Debug)]
enum LifecycleTransition {
    Install,
    // A rejected activate waitUntil is diagnostic. Promotion still proceeds.
    Activate { rejection: Option<String> },
}

impl LifecycleCommit {
    fn matches_phase(
        &self,
        version: &ServiceWorkerVersion,
        registration: Option<&ServiceWorkerRegistration>,
    ) -> bool {
        let Some(registration) = registration else {
            return false;
        };
        match self.transition {
            LifecycleTransition::Install => {
                version.lifecycle_state == ServiceWorkerVersionLifecycleState::Installing
                    && registration.installing_version_id == Some(self.version_id)
            }
            // A newer install can already occupy the waiting slot.
            LifecycleTransition::Activate { .. } => {
                version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating
            }
        }
    }

    fn validate_pending(&self, state: &mut ServiceWorkerRuntimeState) -> bool {
        let Some(version) = state.versions.get_mut(&self.version_id) else {
            return false;
        };
        if version.registration_id != self.registration_id
            || version.pending_commit != Some(self.event_id)
        {
            return false;
        }
        if !self.matches_phase(version, state.registrations.get(&self.registration_id)) {
            version.cancel_pending_commit();
            return false;
        }
        true
    }

    fn write(&self, state: &ServiceWorkerRuntimeState) -> Option<LifecycleWrite> {
        match self.transition {
            LifecycleTransition::Install => {
                registration_store::stored_registration_from_state_locked(
                    state,
                    self.registration_id,
                    self.version_id,
                )
                .map(|record| LifecycleWrite::Install(Box::new(record)))
            }
            LifecycleTransition::Activate { .. } => {
                let version = &state.versions[&self.version_id];
                version.main_script_resource.as_ref()?;
                Some(LifecycleWrite::Promote {
                    key: state.registrations[&self.registration_id].key(),
                    version_id: self.version_id,
                    fetch_handler_existence: version.fetch_handler_existence,
                    fetch_handler_type: version.fetch_handler_type,
                })
            }
        }
    }
}

impl ServiceWorkerRuntimeService {
    pub(super) fn finish_lifecycle_event_completed(&self, event: ServiceWorkerLifecycleCompletion) {
        let mut state = self.inner.state.lock();
        let version_id = event.owner.version_id();
        let Some(version) = state.versions.get(&version_id) else {
            return;
        };
        if &version.run != event.owner.run_identity() || version.pending_commit.is_some() {
            return;
        }
        let (transition, result) = match event.kind {
            ServiceWorkerLifecycleEventKind::Install => (
                LifecycleTransition::Install,
                event
                    .result
                    .map_err(ServiceWorkerRegistrationError::install),
            ),
            ServiceWorkerLifecycleEventKind::Activate => (
                LifecycleTransition::Activate {
                    rejection: event.result.err(),
                },
                Ok(()),
            ),
        };
        let commit = LifecycleCommit {
            registration_id: version.registration_id,
            version_id,
            event_id: event.event_id,
            transition,
            retry: false,
        };
        if !commit.matches_phase(version, state.registrations.get(&version.registration_id)) {
            return;
        }
        if result.is_ok()
            && let Some(write) = commit.write(&state)
        {
            // Freeze the scripts and submit the snapshot in the same critical section.
            state.versions.get_mut(&version_id).unwrap().pending_commit = Some(commit.event_id);
            self.submit_lifecycle_write(commit, write);
            return;
        }
        self.publish_lifecycle_transition(state, commit, result);
    }

    fn submit_lifecycle_write(&self, commit: LifecycleCommit, write: LifecycleWrite) {
        let weak = self.downgrade();
        let complete = move |commit, result| {
            weak.enqueue_service_lane_completion(move |service| {
                service.finish_lifecycle_commit_completed(commit, result);
            });
        };
        let submitted = complete.clone();
        let pending = commit.clone();
        if let Err(error) = self
            .inner
            .resource_store
            .enqueue_lifecycle_write(write, move |result| submitted(pending, result))
        {
            complete(commit, Err(error));
        }
    }

    pub(super) fn retry_activation_commit(&self, commit: LifecycleCommit) {
        let mut state = self.inner.state.lock();
        if !commit.validate_pending(&mut state) {
            return;
        }
        let write = commit
            .write(&state)
            .expect("pending promotion retains its installed script");
        self.submit_lifecycle_write(commit, write);
    }

    fn finish_lifecycle_commit_completed(
        &self,
        mut commit: LifecycleCommit,
        result: anyhow::Result<()>,
    ) {
        let mut state = self.inner.state.lock();
        if !commit.validate_pending(&mut state) {
            return;
        }
        let result = match (result, &commit.transition) {
            (Ok(()), _) => Ok(()),
            (Err(error), LifecycleTransition::Install) => {
                Err(registration_store::registration_error_for_resource_store_failure(error))
            }
            (Err(error), LifecycleTransition::Activate { .. }) => {
                let version_id = commit.version_id;
                if !commit.retry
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
                    commit.retry = true;
                    self.schedule_activation_commit_retry(commit);
                    return;
                }
                let message =
                    format!("could not promote persisted Service Worker version: {error:#}");
                tracing::warn!(%message, ?version_id);
                Err(ServiceWorkerRegistrationError::abort(message))
            }
        };
        self.publish_lifecycle_transition(state, commit, result);
    }

    fn publish_lifecycle_transition(
        &self,
        mut state: MutexGuard<'_, ServiceWorkerRuntimeState>,
        commit: LifecycleCommit,
        result: Result<(), ServiceWorkerRegistrationError>,
    ) {
        let LifecycleCommit {
            registration_id,
            version_id,
            transition,
            ..
        } = commit;
        state
            .versions
            .get_mut(&version_id)
            .unwrap()
            .finish_lifecycle_event();
        let mut progress = match (transition, result) {
            (LifecycleTransition::Install, Ok(())) => {
                self.publish_install_locked(&mut state, registration_id, version_id)
            }
            (LifecycleTransition::Activate { rejection }, Ok(())) => {
                self.publish_activation_locked(&mut state, registration_id, version_id, rejection)
            }
            (transition, Err(error)) => self.fail_lifecycle_locked(
                &mut state,
                registration_id,
                version_id,
                transition,
                error,
            ),
        };
        let unregister = self
            .unregistration_progress_for_registration_if_ready_locked(&mut state, registration_id);
        if unregister.is_empty() {
            if let Some(timeout) = self.maybe_schedule_idle_timeout_locked(&mut state, version_id) {
                progress.push(LifecycleProgress::ScheduleIdleTimeout(timeout));
            }
        } else {
            progress.extend(unregister);
        }
        drop(state);
        for action in progress {
            self.run_lifecycle_progress(action);
        }
    }

    fn publish_install_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<LifecycleProgress> {
        // Notify existing observers of redundancy before changing the waiting
        // slot. An activating predecessor still owns its pending promotion.
        let replaced = state.registrations[&registration_id]
            .waiting_version_id
            .filter(|&id| {
                state.versions.get(&id).is_some_and(|version| {
                    version.lifecycle_state == ServiceWorkerVersionLifecycleState::Installed
                })
            });
        if let Some(id) = replaced {
            state.commit_registration_lifecycle(registration_id, |state, change| {
                change.set_worker_state(
                    state.versions.get_mut(&id).unwrap(),
                    ServiceWorkerVersionLifecycleState::Redundant,
                );
            });
        }
        let pending_job = state.commit_registration_lifecycle(registration_id, |state, change| {
            let registration = state.registrations.get_mut(&registration_id).unwrap();
            registration.installing_version_id = None;
            let job = registration.pending_register_jobs.remove(&version_id);
            registration.waiting_version_id = Some(version_id);
            let version = state.versions.get_mut(&version_id).unwrap();
            change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Installed);
            if job
                .as_ref()
                .is_some_and(|job| job.skip_waiting_after_install())
            {
                version.skip_waiting_requested = true;
            }
            state.record_target_version_updated(version_id);
            job
        });
        if let Some(mut job) = pending_job {
            let callbacks = job.complete();
            if !callbacks.is_empty() {
                let snapshot = service_worker_registration_snapshot(
                    state,
                    &state.registrations[&registration_id],
                );
                ServiceWorkerRegisterJob::publish_locked(state, callbacks, snapshot);
            }
        }
        let mut progress = Vec::new();
        if let Some(id) = replaced {
            progress.extend(self.retire_version_locked(state, id, Retirement::ReplacedWaiting));
        }
        progress.extend(
            self.activation_progress_for_registration_if_ready_locked(state, registration_id),
        );
        progress.extend(self.advance_registration_job_queue_locked(state, registration_id));
        progress
    }

    fn publish_activation_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        rejection: Option<String>,
    ) -> Vec<LifecycleProgress> {
        let replaced = state.commit_registration_lifecycle(registration_id, |state, change| {
            let version = state.versions.get_mut(&version_id).unwrap();
            if let Some(message) = rejection {
                version.last_start_error = Some(message);
            }
            change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Activated);
            state.record_target_version_updated(version_id);
            let registration = state.registrations.get_mut(&registration_id).unwrap();
            if registration.installing_version_id == Some(version_id) {
                registration.installing_version_id = None;
            }
            if registration.waiting_version_id == Some(version_id) {
                registration.waiting_version_id = None;
            }
            let previous = registration
                .active_version_id
                .replace(version_id)
                .filter(|previous| *previous != version_id);
            if let Some(old) = previous.and_then(|id| state.versions.get_mut(&id)) {
                change.set_worker_state(old, ServiceWorkerVersionLifecycleState::Redundant);
            }
            change.replace_controller = previous.is_some();
            previous
        });

        let mut progress = Vec::new();
        if let Some(id) = replaced {
            progress.extend(self.retire_version_locked(state, id, Retirement::ReplacedActive));
        }
        progress.push(LifecycleProgress::ForceUpdatePageLoadCompleted(
            state.take_page_load_waiters_for_version(version_id),
        ));
        let version = state.versions.get_mut(&version_id).unwrap();
        if !version.pending_activation_fetch_events.is_empty() {
            progress.push(LifecycleProgress::DispatchActivationFetches(
                version.pending_activation_fetch_events.drain(..).collect(),
            ));
        }
        // A restart can overlap the activation write. The start completion
        // owns the queued events until the new host is running.
        if matches!(
            version.running_state,
            ServiceWorkerVersionRunningState::Running { .. }
        ) && !version.pending_start_events.is_empty()
        {
            progress.push(LifecycleProgress::DispatchActivatedEvents(
                version.pending_start_events.drain(..).collect(),
            ));
        }
        state.publish_ready_registrations();
        progress.extend(
            self.activation_progress_for_registration_if_ready_locked(state, registration_id),
        );
        progress
    }

    fn fail_lifecycle_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        transition: LifecycleTransition,
        error: ServiceWorkerRegistrationError,
    ) -> Vec<LifecycleProgress> {
        let job = state.commit_registration_lifecycle(registration_id, |state, change| {
            let version = state.versions.get_mut(&version_id).unwrap();
            change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Redundant);
            version.last_start_error = Some(error.message.clone());
            let registration = state.registrations.get_mut(&registration_id).unwrap();
            match transition {
                LifecycleTransition::Install => {
                    registration.installing_version_id = None;
                    registration.pending_register_jobs.remove(&version_id)
                }
                LifecycleTransition::Activate { .. } => {
                    if registration.waiting_version_id == Some(version_id) {
                        registration.waiting_version_id = None;
                    }
                    if registration.active_version_id == Some(version_id) {
                        registration.active_version_id = None;
                    }
                    None
                }
            }
        });
        let reason = match transition {
            LifecycleTransition::Install => Retirement::InstallFailed(&error.message),
            LifecycleTransition::Activate { .. } => Retirement::ActivationFailed(&error.message),
        };
        let mut progress = self.retire_version_locked(state, version_id, reason);
        if let Some(mut job) = job {
            ServiceWorkerRegisterJob::send_all(job.complete(), Err(error));
        }
        progress.extend(self.advance_jobs_after_failed_version_locked(state, registration_id));
        if matches!(transition, LifecycleTransition::Activate { .. }) {
            progress.extend(
                self.activation_progress_for_registration_if_ready_locked(state, registration_id),
            );
        }
        progress
    }

    /// The caller has published the slot change and Redundant state together.
    /// Detach the remaining runtime work before queuing physical deletion.
    fn retire_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        version_id: ServiceWorkerVersionId,
        reason: Retirement<'_>,
    ) -> Vec<LifecycleProgress> {
        let message = match reason {
            Retirement::ReplacedActive => "service worker was replaced by a newer active worker",
            Retirement::ReplacedWaiting => "service worker was replaced by a newer waiting worker",
            Retirement::InstallFailed(message) | Retirement::ActivationFailed(message) => message,
        };
        let mut progress = Vec::new();
        if let Some(version) = state.versions.get_mut(&version_id) {
            debug_assert_eq!(
                version.lifecycle_state,
                ServiceWorkerVersionLifecycleState::Redundant
            );
            version.skip_waiting_requested = false;
            version.idle_timeout_token = None;
            // Each fetch, queued or dispatched, has exactly one job. Take it here:
            // a later worker completion cannot resolve it after version removal.
            let pending = version
                .pending_start_events
                .drain(..)
                .filter(|event| !matches!(event, ServiceWorkerPendingStartEvent::Fetch(_)))
                .collect::<Vec<_>>();
            if !pending.is_empty() {
                progress.push(LifecycleProgress::FailPendingStarts(
                    pending,
                    message.to_owned(),
                ));
            }
            // Fetches waiting for activation have not entered the event count yet.
            for event in version.pending_activation_fetch_events.drain(..) {
                if let Some(job) = state.pending_fetch_jobs.remove(&event.event_id) {
                    progress.push(LifecycleProgress::FetchFailed(Box::new((
                        job,
                        message.to_owned(),
                    ))));
                }
            }
            for (_, job) in state
                .pending_fetch_jobs
                .extract_if(|_, job| job.version_id() == version_id)
            {
                version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
                progress.push(LifecycleProgress::FetchFailed(Box::new((
                    job,
                    message.to_owned(),
                ))));
            }
        }
        if matches!(reason, Retirement::ReplacedActive) {
            // Keep the old active record until registration clear. Late events
            // still need its run identity and count, but its host can stop now.
            progress.push(LifecycleProgress::ForceUpdatePageLoadCompleted(
                state.take_page_load_waiters_for_version(version_id),
            ));
            if let Some(host) = state
                .versions
                .get_mut(&version_id)
                .and_then(|version| version.running_state.take_host_for_shutdown())
            {
                state.record_target_stopped(
                    version_id,
                    host.run_identity(),
                    "replaced_by_newer_active_worker",
                );
                progress.push(LifecycleProgress::TerminateHost(host));
            }
            state.record_target_destroyed(version_id);
        } else {
            state.remove_version_and_release_waiters(version_id, &mut progress);
        }
        if !matches!(reason, Retirement::InstallFailed(_)) {
            self.retire_version_resources(version_id);
        }
        progress
    }

    pub(super) fn run_lifecycle_progress(&self, progress: LifecycleProgress) {
        #[cfg(test)]
        if matches!(
            progress,
            LifecycleProgress::StartWorker(_) | LifecycleProgress::StartMainScriptUpdateCheck(_)
        ) && let Some(requests) = self.inner.registration_work_for_test.get()
        {
            requests.send(progress).unwrap();
            return;
        }

        match progress {
            LifecycleProgress::Dispatch((host, event)) => {
                self.dispatch_lifecycle_event(host, event);
            }
            LifecycleProgress::FailPendingStarts(events, message) => {
                self.fail_pending_start_events(events, &message);
            }
            LifecycleProgress::DispatchActivationFetches(events) => {
                self.dispatch_pending_activation_fetch_events(events);
            }
            LifecycleProgress::DispatchActivatedEvents(events) => {
                self.dispatch_started_worker_events(events);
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

enum Retirement<'a> {
    ReplacedWaiting,
    ReplacedActive,
    InstallFailed(&'a str),
    ActivationFailed(&'a str),
}
