use std::collections::hash_map::Entry;

use super::super::state::ServiceWorkerFetchWaitUntil;
use super::*;
enum FetchAbortTarget<'a> {
    Event(ServiceWorkerEventId),
    Handle(&'a moli_fetch::FetchCancelHandle),
}

enum PendingFetchActivity {
    BodyUpload,
    WaitUntil,
}

impl ServiceWorkerRuntimeService {
    pub(crate) fn abort_controlled_fetch_with_handle_and_reason(
        &self,
        handle: &moli_fetch::FetchCancelHandle,
        reason: Option<crate::structured_clone::V8StructuredClonePayload>,
    ) -> bool {
        self.abort_controlled_fetch_target(FetchAbortTarget::Handle(handle), reason)
    }

    pub(super) fn abort_controlled_fetch_event_with_reason(
        &self,
        event_id: ServiceWorkerEventId,
        reason: Option<crate::structured_clone::V8StructuredClonePayload>,
    ) -> bool {
        self.abort_controlled_fetch_target(FetchAbortTarget::Event(event_id), reason)
    }

    fn abort_controlled_fetch_target(
        &self,
        target: FetchAbortTarget<'_>,
        reason: Option<crate::structured_clone::V8StructuredClonePayload>,
    ) -> bool {
        let aborted = {
            let mut state = self.inner.state.lock();
            let event_id = match target {
                FetchAbortTarget::Event(event_id) => event_id,
                FetchAbortTarget::Handle(handle) => {
                    let Some(event_id) = state.pending_fetch_jobs.iter().find_map(|(id, job)| {
                        job.request_cancel_handle()
                            .same_cancellation_authority(handle)
                            .then_some(*id)
                    }) else {
                        return false;
                    };
                    event_id
                }
            };
            let Some(mut job) = state.pending_fetch_jobs.remove(&event_id) else {
                return false;
            };
            let mut should_update_lifecycle = false;
            if let Some(version) = state.versions.get_mut(&job.version_id())
                && version.run_owner() == *job.owner()
            {
                let activation_len_before = version.pending_activation_fetch_events.len();
                version
                    .pending_activation_fetch_events
                    .retain(|event| event.event_id != event_id);
                let removed_pending_activation =
                    version.pending_activation_fetch_events.len() != activation_len_before;

                version.pending_start_events.retain(|event| {
                    !matches!(
                        event,
                        ServiceWorkerPendingStartEvent::Fetch(event)
                            if event.event_id == event_id
                    )
                });

                if !removed_pending_activation {
                    version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
                }
                should_update_lifecycle = true;
            }
            let stream_cancel = job.body_transfer.as_ref().and_then(|transfer| {
                let body_source_id = transfer.source_id;
                let version = state.versions.get(&job.version_id())?;
                if version.run_owner() != *job.owner() {
                    return None;
                }
                let ServiceWorkerVersionRunningState::Running { host } = &version.running_state
                else {
                    return None;
                };
                (host.run_owner() == *job.owner()).then_some((
                    host.clone(),
                    event_id,
                    body_source_id,
                ))
            });
            let request_signal_abort = state.versions.get(&job.version_id()).and_then(|version| {
                if version.run_owner() != *job.owner() {
                    return None;
                }
                let ServiceWorkerVersionRunningState::Running { host } = &version.running_state
                else {
                    return None;
                };
                (host.run_owner() == *job.owner()).then_some((host.clone(), event_id))
            });
            job.request_cancel_handle().cancel();
            job.cancel_handle.cancel();
            job.cancel_pending_navigation_preload();
            if should_update_lifecycle {
                let unregistration_progress = self
                    .unregistration_progress_for_version_if_ready_locked(
                        &mut state,
                        job.version_id(),
                    );
                let activation_progress = if unregistration_progress.is_empty() {
                    self.activation_progress_for_active_version_if_ready_locked(
                        &mut state,
                        job.version_id(),
                    )
                } else {
                    Vec::new()
                };
                let idle_timeout =
                    self.maybe_schedule_idle_timeout_locked(&mut state, job.version_id());
                let mut progress = unregistration_progress;
                progress.extend(activation_progress);
                Some((
                    job.version_id(),
                    job.run_identity().clone(),
                    job,
                    idle_timeout,
                    progress,
                    stream_cancel,
                    request_signal_abort,
                ))
            } else {
                Some((
                    job.version_id(),
                    job.run_identity().clone(),
                    job,
                    None,
                    Vec::new(),
                    stream_cancel,
                    request_signal_abort,
                ))
            }
        };
        let Some((
            version_id,
            run,
            job,
            idle_timeout,
            lifecycle_progress,
            stream_cancel,
            request_signal_abort,
        )) = aborted
        else {
            return false;
        };
        if let Some((host, event_id)) = request_signal_abort {
            host.abort_fetch_event_request_signal(event_id, reason);
        }
        self.close_job_router_race(&job);
        if let Some((host, event_id, body_source_id)) = stream_cancel {
            host.cancel_fetch_stream(event_id, body_source_id);
        }
        let abort_result =
            ServiceWorkerFetchResult::Failure(crate::network_host::ABORTED_ERROR_TEXT.to_owned());
        let diagnostic = service_worker_fetch_diagnostic_from_job_result(&job, &abort_result);
        self.enqueue_target_fetch_diagnostic(version_id, run, diagnostic);
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle_timeout) = idle_timeout {
            self.schedule_idle_timeout(idle_timeout);
        }
        true
    }

    pub(super) fn finish_fetch_event_completed(&self, completion: ServiceWorkerFetchCompletion) {
        self.finish_fetch_event_response(completion, false);
    }

    pub(super) fn finish_fetch_lifetime_updated(&self, update: ServiceWorkerFetchLifetimeUpdate) {
        match update {
            ServiceWorkerFetchLifetimeUpdate::ResponseReady(completion) => {
                self.finish_fetch_event_response(completion, true);
            }
            ServiceWorkerFetchLifetimeUpdate::WaitUntilSettled { event_id, owner } => {
                self.finish_fetch_activity(event_id, owner, PendingFetchActivity::WaitUntil);
            }
        }
    }

    fn finish_fetch_event_response(
        &self,
        completion: ServiceWorkerFetchCompletion,
        wait_until_pending: bool,
    ) {
        let (version_id, run) = completion.owner.into_parts();
        let (job, result, idle_timeout, lifecycle_progress) = {
            let mut state = self.inner.state.lock();
            {
                let Some(version) = state.versions.get(&version_id) else {
                    return;
                };
                if version.run != run {
                    return;
                }
            }
            let Some(mut job) = state.pending_fetch_jobs.remove(&completion.event_id) else {
                return;
            };
            if wait_until_pending {
                state.pending_fetch_wait_until.insert(
                    completion.event_id,
                    ServiceWorkerFetchWaitUntil {
                        owner: job.owner().clone(),
                        navigation_preload_cancel_handle: job
                            .navigation_preload_cancel_handle
                            .take(),
                    },
                );
                let version = state
                    .versions
                    .get_mut(&version_id)
                    .expect("fetch response belongs to the current run");
                Self::begin_version_event_locked(version);
            } else {
                job.cancel_pending_navigation_preload();
            }
            if matches!(
                completion.result,
                ServiceWorkerFetchResult::FallbackStream(_)
            ) {
                state
                    .pending_fetch_body_uploads
                    .insert(completion.event_id, job.owner().clone());
            } else if let Some(version) = state.versions.get_mut(&version_id) {
                version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            }
            let unregistration_progress =
                self.unregistration_progress_for_version_if_ready_locked(&mut state, version_id);
            let activation_progress = if unregistration_progress.is_empty() {
                self.activation_progress_for_active_version_if_ready_locked(&mut state, version_id)
            } else {
                Vec::new()
            };
            let idle_timeout = self.maybe_schedule_idle_timeout_locked(&mut state, version_id);
            let mut progress = unregistration_progress;
            progress.extend(activation_progress);
            (job, completion.result, idle_timeout, progress)
        };
        let diagnostic = service_worker_fetch_diagnostic_from_job_result(&job, &result);
        self.close_router_race(completion.event_id, job.owner());
        if matches!(
            result,
            ServiceWorkerFetchResult::Response(_) | ServiceWorkerFetchResult::Failure(_)
        ) {
            self.mark_fetch_event_router_source(&job);
        }
        self.enqueue_target_fetch_diagnostic(version_id, run, diagnostic);
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle_timeout) = idle_timeout {
            self.schedule_idle_timeout(idle_timeout);
        }
        match result {
            ServiceWorkerFetchResult::Fallback => {
                self.dispatch_fetch_fallback(job);
            }
            ServiceWorkerFetchResult::FallbackStream(body) => {
                let runtime = self.clone();
                let owner = job.owner().clone();
                let transmitted = body.transmission();
                job.resource_task_runner.spawn(async move {
                    let _ = transmitted.await;
                    runtime.finish_fetch_activity(
                        completion.event_id,
                        owner,
                        PendingFetchActivity::BodyUpload,
                    );
                });
                let mut job = job;
                job.request = job.request.with_upload_body(body);
                job.body_stream = None;
                self.dispatch_fetch_fallback(job);
            }
            ServiceWorkerFetchResult::Response(response) => {
                self.complete_fetch_with_service_worker_response(job, response);
            }
            ServiceWorkerFetchResult::Streamed { head, .. } => {
                self.complete_fetch_with_streamed_response(job, head);
            }
            ServiceWorkerFetchResult::Failure(message) => {
                self.complete_fetch_with_failure(job, message);
            }
        }
    }

    fn finish_fetch_activity(
        &self,
        event_id: ServiceWorkerEventId,
        owner: ServiceWorkerRunOwner,
        activity: PendingFetchActivity,
    ) {
        let (idle_timeout, lifecycle_progress) = {
            let mut state = self.inner.state.lock();
            match activity {
                PendingFetchActivity::BodyUpload => {
                    let Entry::Occupied(upload) = state.pending_fetch_body_uploads.entry(event_id)
                    else {
                        return;
                    };
                    if upload.get() != &owner {
                        return;
                    }
                    upload.remove();
                }
                PendingFetchActivity::WaitUntil => {
                    let Entry::Occupied(wait_until) =
                        state.pending_fetch_wait_until.entry(event_id)
                    else {
                        return;
                    };
                    if wait_until.get().owner != owner {
                        return;
                    }
                    wait_until.remove().cancel_pending_navigation_preload();
                }
            }
            let Some(version) = state.versions.get_mut(&owner.version_id()) else {
                return;
            };
            if &version.run != owner.run_identity() {
                return;
            }
            version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            let mut progress = self.unregistration_progress_for_version_if_ready_locked(
                &mut state,
                owner.version_id(),
            );
            if progress.is_empty() {
                progress.extend(self.activation_progress_for_active_version_if_ready_locked(
                    &mut state,
                    owner.version_id(),
                ));
            }
            let idle = self.maybe_schedule_idle_timeout_locked(&mut state, owner.version_id());
            (idle, progress)
        };
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle) = idle_timeout {
            self.schedule_idle_timeout(idle);
        }
    }

    pub(super) fn finish_message_event_completed(
        &self,
        completion: ServiceWorkerMessageCompletion,
    ) {
        self.finish_functional_event_completion(completion.owner, completion.result);
    }

    pub(super) fn finish_notification_event_completed(
        &self,
        completion: ServiceWorkerNotificationCompletion,
    ) {
        self.finish_functional_event_completion(completion.owner, completion.result);
    }

    pub(super) fn finish_push_event_completed(&self, completion: ServiceWorkerPushCompletion) {
        self.finish_functional_event_completion(completion.owner, completion.result);
    }

    pub(super) fn finish_sync_event_completed(&self, completion: ServiceWorkerSyncCompletion) {
        enum SyncFollowUp {
            Refire { scope_url: Url, tag: String },
            Retry { scope_url: Url, tag: String },
        }

        let (idle_timeout, lifecycle_progress, follow_up) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&completion.owner.version_id()) else {
                return;
            };
            if &version.run != completion.owner.run_identity() {
                return;
            }
            version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            let sync_key = (completion.registration_id, completion.tag);
            let mut follow_up = None;
            match completion.result {
                Ok(()) => {
                    match state
                        .sync_registrations
                        .get_mut(&sync_key)
                        .and_then(|record| record.finish_active_dispatch(completion.event_id))
                    {
                        Some(true) => {
                            if let Some(record) = state.sync_registrations.get_mut(&sync_key) {
                                record.failed_attempts = 0;
                            }
                            follow_up = state.registrations.get(&sync_key.0).map(|registration| {
                                SyncFollowUp::Refire {
                                    scope_url: registration.scope_url.clone(),
                                    tag: sync_key.1.clone(),
                                }
                            });
                        }
                        Some(false) => {
                            state.sync_registrations.remove(&sync_key);
                        }
                        None => {}
                    }
                }
                Err(message) => {
                    version.last_start_error = Some(message);
                    let dispatch_refire = state
                        .sync_registrations
                        .get_mut(&sync_key)
                        .and_then(|record| record.finish_active_dispatch(completion.event_id));
                    match dispatch_refire {
                        Some(true) => {
                            if let Some(record) = state.sync_registrations.get_mut(&sync_key) {
                                record.failed_attempts = 0;
                            }
                            follow_up = state.registrations.get(&sync_key.0).map(|registration| {
                                SyncFollowUp::Refire {
                                    scope_url: registration.scope_url.clone(),
                                    tag: sync_key.1.clone(),
                                }
                            });
                        }
                        Some(false) => match state.sync_registrations.get_mut(&sync_key) {
                            Some(record) if record.failed_attempts == 0 => {
                                record.failed_attempts = 1;
                                follow_up =
                                    state.registrations.get(&sync_key.0).map(|registration| {
                                        SyncFollowUp::Retry {
                                            scope_url: registration.scope_url.clone(),
                                            tag: sync_key.1.clone(),
                                        }
                                    });
                            }
                            Some(_) => {
                                state.sync_registrations.remove(&sync_key);
                            }
                            None => {}
                        },
                        None => {}
                    }
                }
            }
            let unregistration_progress = self.unregistration_progress_for_version_if_ready_locked(
                &mut state,
                completion.owner.version_id(),
            );
            let activation_progress = if unregistration_progress.is_empty() {
                self.activation_progress_for_active_version_if_ready_locked(
                    &mut state,
                    completion.owner.version_id(),
                )
            } else {
                Vec::new()
            };
            let idle_timeout =
                self.maybe_schedule_idle_timeout_locked(&mut state, completion.owner.version_id());
            let mut progress = unregistration_progress;
            progress.extend(activation_progress);
            (idle_timeout, progress, follow_up)
        };
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle_timeout) = idle_timeout {
            self.schedule_idle_timeout(idle_timeout);
        }
        if let Some(follow_up) = follow_up {
            match follow_up {
                SyncFollowUp::Refire { scope_url, tag } => {
                    let _ = self.register_sync_for_scope(&scope_url, tag);
                }
                SyncFollowUp::Retry { scope_url, tag } => {
                    let _ = self.retry_sync_for_scope(&scope_url, &tag);
                }
            }
        }
    }

    pub(super) fn finish_periodic_sync_event_completed(
        &self,
        completion: ServiceWorkerPeriodicSyncCompletion,
    ) {
        let (idle_timeout, lifecycle_progress, refire) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&completion.owner.version_id()) else {
                return;
            };
            if &version.run != completion.owner.run_identity()
                || version.registration_id != completion.registration_id
            {
                return;
            }
            version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            if let Err(message) = &completion.result {
                version.last_start_error = Some(format!(
                    "periodicsync `{}` failed: {message}",
                    completion.tag
                ));
            }
            let periodic_sync_key = (completion.registration_id, completion.tag.clone());
            let refire = state
                .periodic_sync_registrations
                .get_mut(&periodic_sync_key)
                .and_then(|record| record.finish_active_dispatch(completion.event_id))
                .filter(|refire_after_finish| *refire_after_finish)
                .and_then(|_| {
                    state
                        .registrations
                        .get(&periodic_sync_key.0)
                        .map(|registration| (registration.scope_url.clone(), periodic_sync_key.1))
                });
            let unregistration_progress = self.unregistration_progress_for_version_if_ready_locked(
                &mut state,
                completion.owner.version_id(),
            );
            let activation_progress = if unregistration_progress.is_empty() {
                self.activation_progress_for_active_version_if_ready_locked(
                    &mut state,
                    completion.owner.version_id(),
                )
            } else {
                Vec::new()
            };
            let idle_timeout =
                self.maybe_schedule_idle_timeout_locked(&mut state, completion.owner.version_id());
            let mut progress = unregistration_progress;
            progress.extend(activation_progress);
            (idle_timeout, progress, refire)
        };
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle_timeout) = idle_timeout {
            self.schedule_idle_timeout(idle_timeout);
        }
        if let Some((scope_url, tag)) = refire {
            let _ = self.dispatch_periodic_sync_for_scope(&scope_url, &tag);
        }
    }
}

pub(super) fn service_worker_fetch_diagnostic_from_job_result(
    job: &ServiceWorkerFetchJob,
    result: &ServiceWorkerFetchResult,
) -> crate::runtime::RendererServiceWorkerFetchDiagnostic {
    let result = match result {
        ServiceWorkerFetchResult::Fallback | ServiceWorkerFetchResult::FallbackStream(_) => {
            crate::runtime::RendererServiceWorkerFetchDiagnosticResult::Fallback
        }
        ServiceWorkerFetchResult::Response(response) => {
            service_worker_response_diagnostic(job, &response.head, response.body.len())
        }
        ServiceWorkerFetchResult::Streamed { head, body_len } => {
            service_worker_response_diagnostic(job, head, *body_len)
        }
        ServiceWorkerFetchResult::Failure(message) => {
            crate::runtime::RendererServiceWorkerFetchDiagnosticResult::Failure {
                message: message.clone(),
            }
        }
    };
    crate::runtime::RendererServiceWorkerFetchDiagnostic {
        internal_id: job.internal_id,
        document_url: job.network_context.document_url.as_str().to_owned(),
        request_url: job.request.url.as_str().to_owned(),
        method: job.request.method.clone(),
        request_headers: job.request.request_headers.to_byte_strings(),
        request_body: request_body_text(&job.request.body),
        destination: service_worker_fetch_diagnostic_destination(job.network_context.resource_type)
            .to_owned(),
        result,
    }
}

fn service_worker_fetch_diagnostic_destination(
    resource_type: crate::types::SubresourceResourceType,
) -> &'static str {
    match resource_type {
        crate::types::SubresourceResourceType::Script => "script",
        crate::types::SubresourceResourceType::Stylesheet => "style",
        crate::types::SubresourceResourceType::Image => "image",
        crate::types::SubresourceResourceType::Font => "font",
        crate::types::SubresourceResourceType::Audio => "audio",
        crate::types::SubresourceResourceType::Video => "video",
        crate::types::SubresourceResourceType::Media => "video",
        crate::types::SubresourceResourceType::TextTrack => "track",
        crate::types::SubresourceResourceType::Dictionary => "dictionary",
        _ => "",
    }
}

impl ServiceWorkerRuntimeService {
    fn finish_functional_event_completion(
        &self,
        owner: crate::service_worker_runtime::ServiceWorkerRunOwner,
        result: std::result::Result<(), String>,
    ) {
        let (idle_timeout, lifecycle_progress) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&owner.version_id()) else {
                return;
            };
            if &version.run != owner.run_identity() {
                return;
            }
            version.in_flight_event_count = version.in_flight_event_count.saturating_sub(1);
            if let Err(message) = result {
                version.last_start_error = Some(message);
            }
            let unregistration_progress = self.unregistration_progress_for_version_if_ready_locked(
                &mut state,
                owner.version_id(),
            );
            let activation_progress = if unregistration_progress.is_empty() {
                self.activation_progress_for_active_version_if_ready_locked(
                    &mut state,
                    owner.version_id(),
                )
            } else {
                Vec::new()
            };
            let idle_timeout =
                self.maybe_schedule_idle_timeout_locked(&mut state, owner.version_id());
            let mut progress = unregistration_progress;
            progress.extend(activation_progress);
            (idle_timeout, progress)
        };
        for progress in lifecycle_progress {
            self.run_lifecycle_progress(progress);
        }
        if let Some(idle_timeout) = idle_timeout {
            self.schedule_idle_timeout(idle_timeout);
        }
    }
}

fn service_worker_response_diagnostic(
    job: &ServiceWorkerFetchJob,
    head: &moli_fetch_types::FetchResponseHead,
    body_len: usize,
) -> crate::runtime::RendererServiceWorkerFetchDiagnosticResult {
    crate::runtime::RendererServiceWorkerFetchDiagnosticResult::Response {
        final_url: head
            .metadata
            .final_url()
            .unwrap_or(&job.request.url)
            .as_str()
            .to_owned(),
        status: head.status,
        status_text: head.status_text.clone(),
        response_headers: head.headers.clone(),
        body_len,
    }
}
