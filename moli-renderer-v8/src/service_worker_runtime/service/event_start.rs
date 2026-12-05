use rusqlite::ErrorCode;

use super::*;

impl ServiceWorkerRuntimeService {
    pub(super) fn begin_version_event_locked(version: &mut ServiceWorkerVersion) {
        version.in_flight_event_count += 1;
        version.idle_timeout_token = None;
    }

    pub(super) fn maybe_schedule_idle_timeout_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        version_id: ServiceWorkerVersionId,
    ) -> Option<ServiceWorkerIdleTimeout> {
        let version = state.versions.get_mut(&version_id)?;
        if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activated
            || version.in_flight_event_count != 0
            || !version.pending_start_events.is_empty()
            || !version.pending_activation_fetch_events.is_empty()
        {
            return None;
        }
        let registration_id = version.registration_id;
        let owner = version.run_owner();
        let ServiceWorkerVersionRunningState::Running { host } = &version.running_state else {
            return None;
        };
        if !host.has_running_worker() {
            return None;
        }
        if !state
            .registrations
            .get(&registration_id)
            .is_some_and(|registration| registration.active_version_id == Some(version_id))
        {
            return None;
        }
        let token = ServiceWorkerIdleTimeoutToken::fresh();
        version.idle_timeout_token = Some(token.clone());
        Some(ServiceWorkerIdleTimeout { owner, token })
    }

    pub(super) fn fail_pending_start_events(
        &self,
        failed_pending_events: Vec<ServiceWorkerPendingStartEvent>,
        message: &str,
    ) {
        for event in failed_pending_events {
            match event {
                ServiceWorkerPendingStartEvent::Fetch(event) => {
                    self.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
                        event_id: event.event_id,
                        owner: event.owner.clone(),
                        result: ServiceWorkerFetchResult::Failure(message.to_owned()),
                    });
                }
                ServiceWorkerPendingStartEvent::Lifecycle(event) => {
                    self.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
                        event_id: event.event_id,
                        owner: event.owner.clone(),
                        kind: event.kind,
                        result: Err(message.to_owned()),
                    });
                }
                ServiceWorkerPendingStartEvent::Message(event) => {
                    self.finish_message_event_completed(ServiceWorkerMessageCompletion {
                        event_id: event.event_id,
                        owner: event.owner.clone(),
                        result: Err(message.to_owned()),
                    });
                }
                ServiceWorkerPendingStartEvent::Notification(event) => {
                    self.finish_notification_event_completed(ServiceWorkerNotificationCompletion {
                        event_id: event.event_id,
                        owner: event.owner.clone(),
                        result: Err(message.to_owned()),
                    });
                }
                ServiceWorkerPendingStartEvent::Push(event) => {
                    self.finish_push_event_completed(ServiceWorkerPushCompletion {
                        event_id: event.event_id,
                        owner: event.owner.clone(),
                        result: Err(message.to_owned()),
                    });
                }
                ServiceWorkerPendingStartEvent::Sync(event) => {
                    self.finish_sync_event_completed(ServiceWorkerSyncCompletion {
                        event_id: event.event_id,
                        registration_id: event.registration_id,
                        owner: event.owner.clone(),
                        tag: event.tag,
                        result: Err(message.to_owned()),
                    });
                }
                ServiceWorkerPendingStartEvent::PeriodicSync(event) => {
                    self.finish_periodic_sync_event_completed(
                        ServiceWorkerPeriodicSyncCompletion {
                            event_id: event.event_id,
                            registration_id: event.registration_id,
                            owner: event.owner.clone(),
                            tag: event.tag,
                            result: Err(message.to_owned()),
                        },
                    );
                }
            }
        }
    }

    pub(super) fn dispatch_lifecycle_event(
        &self,
        host: SharedRendererServiceWorkerHost,
        event: ServiceWorkerLifecycleEvent,
    ) {
        if host.dispatch_lifecycle_event(event.clone()) {
            return;
        }
        self.enqueue_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
            event_id: event.event_id,
            owner: event.owner.clone(),
            kind: event.kind,
            result: Err(
                "service worker lifecycle dispatch failed: worker is not running".to_owned(),
            ),
        });
    }

    pub(super) fn lifecycle_start_to_progress(
        start: ServiceWorkerLifecycleStart,
    ) -> Option<LifecycleProgress> {
        match start {
            ServiceWorkerLifecycleStart::Dispatch(dispatch) => {
                Some(LifecycleProgress::Dispatch(dispatch))
            }
            ServiceWorkerLifecycleStart::Start(launch) => {
                Some(LifecycleProgress::StartWorker(launch))
            }
            ServiceWorkerLifecycleStart::Queued => None,
        }
    }

    pub(super) fn activation_progress_for_registration_if_ready_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
    ) -> Vec<LifecycleProgress> {
        let Some(waiting_version_id) = state
            .registrations
            .get(&registration_id)
            .and_then(|registration| registration.waiting_version_id)
        else {
            return Vec::new();
        };
        self.try_activate_waiting_version_locked(state, registration_id, waiting_version_id)
            .unwrap_or_default()
    }

    pub(super) fn activation_progress_for_active_version_if_ready_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        active_version_id: ServiceWorkerVersionId,
    ) -> Vec<LifecycleProgress> {
        let Some(registration_id) = state
            .versions
            .get(&active_version_id)
            .map(|version| version.registration_id)
        else {
            return Vec::new();
        };
        let Some(registration) = state.registrations.get(&registration_id) else {
            return Vec::new();
        };
        if registration.active_version_id != Some(active_version_id) {
            return Vec::new();
        }
        self.activation_progress_for_registration_if_ready_locked(state, registration_id)
    }

    pub(super) fn unregistration_progress_for_registration_if_ready_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
    ) -> Vec<LifecycleProgress> {
        let Some(registration) = state.registrations.get(&registration_id) else {
            return Vec::new();
        };
        if !registration_ready_to_delete_locked(state, registration) {
            return Vec::new();
        }
        // The persistent registration-map entry was removed by Unregister.
        // Clearing this retired registration must not delete a replacement
        // that has since been registered at the same storage key and scope.
        self.clear_registration_locked(state, registration_id)
    }

    pub(super) fn clear_registration_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
    ) -> Vec<LifecycleProgress> {
        let Some(registration) = state.registrations.get(&registration_id) else {
            return Vec::new();
        };
        let versions = [
            registration.installing_version_id,
            registration.waiting_version_id,
            registration.active_version_id,
        ];
        let unregistered = registration.pending_unregistration;
        for version_id in versions.into_iter().flatten() {
            if unregistered {
                self.retire_waiting_version_resources_locked(version_id);
            }
            state.commit_registration_lifecycle(registration_id, |state, change| {
                if let Some(version) = state.versions.get_mut(&version_id) {
                    change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Redundant);
                }
            });
            // Keep the worker in its slot until the subsequent attributes task.
            state.commit_registration_lifecycle(registration_id, |state, _| {
                let registration = state
                    .registrations
                    .get_mut(&registration_id)
                    .expect("registration being cleared");
                if registration.installing_version_id == Some(version_id) {
                    registration.installing_version_id = None;
                }
                if registration.waiting_version_id == Some(version_id) {
                    registration.waiting_version_id = None;
                }
                if registration.active_version_id == Some(version_id) {
                    registration.active_version_id = None;
                }
            });
        }
        publish_controller_change_for_controlled_clients_locked(state, registration_id);
        execute_pending_clear_locked(state, registration_id)
    }

    pub(super) fn unregistration_progress_for_version_if_ready_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<LifecycleProgress> {
        let Some(registration_id) = state
            .versions
            .get(&version_id)
            .map(|version| version.registration_id)
        else {
            return Vec::new();
        };
        self.unregistration_progress_for_registration_if_ready_locked(state, registration_id)
    }

    pub(super) fn lifecycle_event_for_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        version_id: ServiceWorkerVersionId,
        kind: ServiceWorkerLifecycleEventKind,
    ) -> Option<anyhow::Result<ServiceWorkerLifecycleStart>> {
        let (registration_id, scope_url, storage_key) = {
            let version = state.versions.get(&version_id)?;
            let registration = state.registrations.get(&version.registration_id)?;
            match kind {
                ServiceWorkerLifecycleEventKind::Install => {
                    if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Installing {
                        return None;
                    }
                    if registration.installing_version_id != Some(version_id) {
                        return None;
                    }
                }
                ServiceWorkerLifecycleEventKind::Activate => {
                    if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Installed {
                        return None;
                    }
                    if registration.waiting_version_id != Some(version_id)
                        || registration.pending_unregistration
                        || state.versions.values().any(|version| {
                            version.registration_id == registration.id
                                && version.lifecycle_state
                                    == ServiceWorkerVersionLifecycleState::Activating
                        })
                    {
                        return None;
                    }
                    if registration.active_version_id.is_some()
                        && !version.skip_waiting_requested
                        && !registration_ready_to_activate_locked(state, registration)
                    {
                        return None;
                    }
                }
            }
            (
                version.registration_id,
                registration.scope_url.clone(),
                registration.storage_key.clone(),
            )
        };

        enum LifecycleRunningAction {
            Dispatch(SharedRendererServiceWorkerHost),
            QueueStarting,
            StartStopped,
        }

        let version = state.versions.get(&version_id)?;
        let running_action = match &version.running_state {
            ServiceWorkerVersionRunningState::Running { host } if host.has_running_worker() => {
                LifecycleRunningAction::Dispatch(host.clone())
            }
            ServiceWorkerVersionRunningState::Starting { .. } => {
                LifecycleRunningAction::QueueStarting
            }
            ServiceWorkerVersionRunningState::Stopped => LifecycleRunningAction::StartStopped,
            ServiceWorkerVersionRunningState::Running { .. } => return None,
        };

        // Make the installed script durable as the active version before
        // exposing the new controller or dispatching its activate event.
        if kind == ServiceWorkerLifecycleEventKind::Activate
            && version.main_script_resource.is_some()
            && let Err(error) = self.inner.resource_store.promote_version(
                state.registrations[&registration_id].key(),
                version_id,
                version.fetch_handler_existence,
                version.fetch_handler_type,
            )
        {
            return Some(Err(error));
        }

        let version = state.versions.get_mut(&version_id).unwrap();
        let start = match running_action {
            LifecycleRunningAction::Dispatch(host) => {
                Self::begin_version_event_locked(version);
                let event_id =
                    ServiceWorkerEventId(self.inner.next_event_id.fetch_add(1, Ordering::Relaxed));
                ServiceWorkerLifecycleStart::Dispatch((
                    host,
                    ServiceWorkerLifecycleEvent {
                        event_id,
                        owner: version.run_owner(),
                        kind,
                    },
                ))
            }
            LifecycleRunningAction::QueueStarting => {
                Self::begin_version_event_locked(version);
                let event_id =
                    ServiceWorkerEventId(self.inner.next_event_id.fetch_add(1, Ordering::Relaxed));
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Lifecycle(
                        ServiceWorkerLifecycleEvent {
                            event_id,
                            owner: version.run_owner(),
                            kind,
                        },
                    ));
                ServiceWorkerLifecycleStart::Queued
            }
            LifecycleRunningAction::StartStopped => {
                let owner = version.replace_run_owner();
                version.last_start_error = None;
                let host = RendererServiceWorkerHost::new_loading(&owner);
                let params = version.launch_config.to_launch_params(
                    registration_id,
                    &owner,
                    version.script_url.clone(),
                    scope_url,
                    storage_key,
                    version.script_kind,
                );
                Self::begin_version_event_locked(version);
                let event_id =
                    ServiceWorkerEventId(self.inner.next_event_id.fetch_add(1, Ordering::Relaxed));
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Lifecycle(
                        ServiceWorkerLifecycleEvent {
                            event_id,
                            owner,
                            kind,
                        },
                    ));
                version.running_state =
                    ServiceWorkerVersionRunningState::Starting { host: host.clone() };
                ServiceWorkerLifecycleStart::Start(Box::new(ServiceWorkerQueuedLaunch {
                    params,
                    host,
                    preloaded_script: None,
                }))
            }
        };
        Some(Ok(start))
    }

    pub(super) fn start_message_event_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        storage_key: String,
        mut event: ServiceWorkerMessageEvent,
    ) -> ServiceWorkerMessageStart {
        let Some(version) = state.versions.get_mut(&event.owner.version_id()) else {
            return ServiceWorkerMessageStart::Dropped;
        };
        if version.registration_id != registration_id
            || version.lifecycle_state == ServiceWorkerVersionLifecycleState::Redundant
        {
            return ServiceWorkerMessageStart::Dropped;
        }

        match &version.running_state {
            ServiceWorkerVersionRunningState::Running { host } if host.has_running_worker() => {
                let host = host.clone();
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                ServiceWorkerMessageStart::Dispatch(Box::new((host, event)))
            }
            ServiceWorkerVersionRunningState::Starting { .. } => {
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Message(event));
                ServiceWorkerMessageStart::Queued
            }
            ServiceWorkerVersionRunningState::Stopped => {
                let owner = version.replace_run_owner();
                version.last_start_error = None;
                let host = RendererServiceWorkerHost::new_loading(&owner);
                let params = version.launch_config.to_launch_params(
                    registration_id,
                    &owner,
                    version.script_url.clone(),
                    scope_url,
                    storage_key,
                    version.script_kind,
                );
                Self::begin_version_event_locked(version);
                event.owner = owner;
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Message(event));
                version.running_state =
                    ServiceWorkerVersionRunningState::Starting { host: host.clone() };
                ServiceWorkerMessageStart::Start(Box::new(ServiceWorkerQueuedLaunch {
                    params,
                    host,
                    preloaded_script: None,
                }))
            }
            ServiceWorkerVersionRunningState::Running { .. } => ServiceWorkerMessageStart::Dropped,
        }
    }

    pub(super) fn start_notification_event_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        storage_key: String,
        mut event: ServiceWorkerNotificationEvent,
    ) -> ServiceWorkerNotificationStart {
        let Some(version) = state.versions.get_mut(&event.owner.version_id()) else {
            return ServiceWorkerNotificationStart::Dropped;
        };
        if version.registration_id != registration_id {
            return ServiceWorkerNotificationStart::Dropped;
        }
        if version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating {
            Self::begin_version_event_locked(version);
            event.owner = version.run_owner();
            version
                .pending_start_events
                .push_back(ServiceWorkerPendingStartEvent::Notification(event));
            return ServiceWorkerNotificationStart::Queued;
        }
        if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activated {
            return ServiceWorkerNotificationStart::Dropped;
        }

        match &version.running_state {
            ServiceWorkerVersionRunningState::Running { host } if host.has_running_worker() => {
                let host = host.clone();
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                ServiceWorkerNotificationStart::Dispatch(Box::new((host, event)))
            }
            ServiceWorkerVersionRunningState::Starting { .. } => {
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Notification(event));
                ServiceWorkerNotificationStart::Queued
            }
            ServiceWorkerVersionRunningState::Stopped => {
                let owner = version.replace_run_owner();
                version.last_start_error = None;
                let host = RendererServiceWorkerHost::new_loading(&owner);
                let params = version.launch_config.to_launch_params(
                    registration_id,
                    &owner,
                    version.script_url.clone(),
                    scope_url,
                    storage_key,
                    version.script_kind,
                );
                Self::begin_version_event_locked(version);
                event.owner = owner;
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Notification(event));
                version.running_state =
                    ServiceWorkerVersionRunningState::Starting { host: host.clone() };
                ServiceWorkerNotificationStart::Start(Box::new(ServiceWorkerQueuedLaunch {
                    params,
                    host,
                    preloaded_script: None,
                }))
            }
            ServiceWorkerVersionRunningState::Running { .. } => {
                ServiceWorkerNotificationStart::Dropped
            }
        }
    }

    pub(super) fn start_push_event_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        storage_key: String,
        mut event: ServiceWorkerPushEvent,
    ) -> ServiceWorkerPushStart {
        let Some(version) = state.versions.get_mut(&event.owner.version_id()) else {
            return ServiceWorkerPushStart::Dropped;
        };
        if version.registration_id != registration_id {
            return ServiceWorkerPushStart::Dropped;
        }
        if version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating {
            Self::begin_version_event_locked(version);
            event.owner = version.run_owner();
            version
                .pending_start_events
                .push_back(ServiceWorkerPendingStartEvent::Push(event));
            return ServiceWorkerPushStart::Queued;
        }
        if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activated {
            return ServiceWorkerPushStart::Dropped;
        }

        match &version.running_state {
            ServiceWorkerVersionRunningState::Running { host } if host.has_running_worker() => {
                let host = host.clone();
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                ServiceWorkerPushStart::Dispatch(Box::new((host, event)))
            }
            ServiceWorkerVersionRunningState::Starting { .. } => {
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Push(event));
                ServiceWorkerPushStart::Queued
            }
            ServiceWorkerVersionRunningState::Stopped => {
                let owner = version.replace_run_owner();
                version.last_start_error = None;
                let host = RendererServiceWorkerHost::new_loading(&owner);
                let params = version.launch_config.to_launch_params(
                    registration_id,
                    &owner,
                    version.script_url.clone(),
                    scope_url,
                    storage_key,
                    version.script_kind,
                );
                Self::begin_version_event_locked(version);
                event.owner = owner;
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Push(event));
                version.running_state =
                    ServiceWorkerVersionRunningState::Starting { host: host.clone() };
                ServiceWorkerPushStart::Start(Box::new(ServiceWorkerQueuedLaunch {
                    params,
                    host,
                    preloaded_script: None,
                }))
            }
            ServiceWorkerVersionRunningState::Running { .. } => ServiceWorkerPushStart::Dropped,
        }
    }

    pub(super) fn start_sync_event_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        storage_key: String,
        mut event: ServiceWorkerSyncEvent,
    ) -> ServiceWorkerSyncStart {
        let Some(version) = state.versions.get_mut(&event.owner.version_id()) else {
            return ServiceWorkerSyncStart::Dropped;
        };
        if version.registration_id != registration_id {
            return ServiceWorkerSyncStart::Dropped;
        }
        if version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating {
            Self::begin_version_event_locked(version);
            event.owner = version.run_owner();
            version
                .pending_start_events
                .push_back(ServiceWorkerPendingStartEvent::Sync(event));
            return ServiceWorkerSyncStart::Queued;
        }
        if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activated {
            return ServiceWorkerSyncStart::Dropped;
        }

        match &version.running_state {
            ServiceWorkerVersionRunningState::Running { host } if host.has_running_worker() => {
                let host = host.clone();
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                ServiceWorkerSyncStart::Dispatch(Box::new((host, event)))
            }
            ServiceWorkerVersionRunningState::Starting { .. } => {
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Sync(event));
                ServiceWorkerSyncStart::Queued
            }
            ServiceWorkerVersionRunningState::Stopped => {
                let owner = version.replace_run_owner();
                version.last_start_error = None;
                let host = RendererServiceWorkerHost::new_loading(&owner);
                let params = version.launch_config.to_launch_params(
                    registration_id,
                    &owner,
                    version.script_url.clone(),
                    scope_url,
                    storage_key,
                    version.script_kind,
                );
                Self::begin_version_event_locked(version);
                event.owner = owner;
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::Sync(event));
                version.running_state =
                    ServiceWorkerVersionRunningState::Starting { host: host.clone() };
                ServiceWorkerSyncStart::Start(Box::new(ServiceWorkerQueuedLaunch {
                    params,
                    host,
                    preloaded_script: None,
                }))
            }
            ServiceWorkerVersionRunningState::Running { .. } => ServiceWorkerSyncStart::Dropped,
        }
    }

    pub(super) fn start_periodic_sync_event_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        storage_key: String,
        mut event: ServiceWorkerPeriodicSyncEvent,
    ) -> ServiceWorkerPeriodicSyncStart {
        let Some(version) = state.versions.get_mut(&event.owner.version_id()) else {
            return ServiceWorkerPeriodicSyncStart::Dropped;
        };
        if version.registration_id != registration_id {
            return ServiceWorkerPeriodicSyncStart::Dropped;
        }
        if version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating {
            Self::begin_version_event_locked(version);
            event.owner = version.run_owner();
            version
                .pending_start_events
                .push_back(ServiceWorkerPendingStartEvent::PeriodicSync(event));
            return ServiceWorkerPeriodicSyncStart::Queued;
        }
        if version.lifecycle_state != ServiceWorkerVersionLifecycleState::Activated {
            return ServiceWorkerPeriodicSyncStart::Dropped;
        }

        match &version.running_state {
            ServiceWorkerVersionRunningState::Running { host } if host.has_running_worker() => {
                let host = host.clone();
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                ServiceWorkerPeriodicSyncStart::Dispatch(Box::new((host, event)))
            }
            ServiceWorkerVersionRunningState::Starting { .. } => {
                Self::begin_version_event_locked(version);
                event.owner = version.run_owner();
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::PeriodicSync(event));
                ServiceWorkerPeriodicSyncStart::Queued
            }
            ServiceWorkerVersionRunningState::Stopped => {
                let owner = version.replace_run_owner();
                version.last_start_error = None;
                let host = RendererServiceWorkerHost::new_loading(&owner);
                let params = version.launch_config.to_launch_params(
                    registration_id,
                    &owner,
                    version.script_url.clone(),
                    scope_url,
                    storage_key,
                    version.script_kind,
                );
                Self::begin_version_event_locked(version);
                event.owner = owner;
                version
                    .pending_start_events
                    .push_back(ServiceWorkerPendingStartEvent::PeriodicSync(event));
                version.running_state =
                    ServiceWorkerVersionRunningState::Starting { host: host.clone() };
                ServiceWorkerPeriodicSyncStart::Start(Box::new(ServiceWorkerQueuedLaunch {
                    params,
                    host,
                    preloaded_script: None,
                }))
            }
            ServiceWorkerVersionRunningState::Running { .. } => {
                ServiceWorkerPeriodicSyncStart::Dropped
            }
        }
    }

    pub(super) fn try_activate_waiting_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Option<Vec<LifecycleProgress>> {
        if state
            .pending_activation_commit_retries
            .contains(&version_id)
        {
            return None;
        }
        self.start_activation_locked(state, registration_id, version_id, true)
    }

    pub(super) fn finish_activation_commit_retry(&self, version_id: ServiceWorkerVersionId) {
        let progress = {
            let mut state = self.inner.state.lock();
            if !state.pending_activation_commit_retries.remove(&version_id) {
                return;
            }
            let Some(version) = state.versions.get(&version_id) else {
                return;
            };
            let registration_id = version.registration_id;
            self.start_activation_locked(&mut state, registration_id, version_id, false)
                .unwrap_or_default()
        };
        for step in progress {
            self.run_lifecycle_progress(step);
        }
    }

    fn start_activation_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        can_retry: bool,
    ) -> Option<Vec<LifecycleProgress>> {
        if state.versions.get(&version_id)?.registration_id != registration_id {
            return None;
        }
        let start = match self.lifecycle_event_for_version_locked(
            state,
            version_id,
            ServiceWorkerLifecycleEventKind::Activate,
        )? {
            Ok(start) => start,
            Err(error) => {
                if can_retry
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
                    state.pending_activation_commit_retries.insert(version_id);
                    return Some(vec![LifecycleProgress::ScheduleActivationCommitRetry(
                        version_id,
                    )]);
                }
                let message =
                    format!("could not promote persisted Service Worker version: {error:#}");
                tracing::warn!(%message, ?version_id);
                state.commit_registration_lifecycle(registration_id, |state, change| {
                    let version = state.versions.get_mut(&version_id).unwrap();
                    change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Redundant);
                    version.last_start_error = Some(message);
                    state
                        .registrations
                        .get_mut(&registration_id)
                        .unwrap()
                        .waiting_version_id = None;
                });
                self.retire_waiting_version_resources_locked(version_id);
                let mut progress = vec![LifecycleProgress::ForceUpdatePageLoadCompleted(
                    state.take_page_load_waiters_for_version(version_id),
                )];
                progress.extend(self.cleanup_failed_version_locked(
                    state,
                    registration_id,
                    version_id,
                ));
                progress.extend(
                    self.unregistration_progress_for_registration_if_ready_locked(
                        state,
                        registration_id,
                    ),
                );
                return Some(progress);
            }
        };
        let mut progress =
            self.publish_activating_version_locked(state, registration_id, version_id);
        if let Some(start) = Self::lifecycle_start_to_progress(start) {
            progress.push(start);
        }
        Some(progress)
    }

    pub(super) fn publish_activating_version_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Vec<LifecycleProgress> {
        let progress = state.commit_registration_lifecycle(registration_id, |state, change| {
            let registration = state.registrations.get_mut(&registration_id).unwrap();
            let previous_active_version_id = registration.active_version_id.replace(version_id);
            registration.waiting_version_id = None;
            let mut progress = Vec::new();
            let mut failed_replaced_pending_events = Vec::new();
            let mut failed_replaced_fetch_completions = Vec::new();
            let mut previous_target_cleanup = None;
            if let Some(previous_active_version_id) = previous_active_version_id
                && previous_active_version_id != version_id
                && let Some(previous_version) = state.versions.get_mut(&previous_active_version_id)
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
                let previous_host = previous_version.running_state.take_host_for_shutdown();
                let previous_host_run = previous_host.as_ref().map(|host| host.run_identity());
                if let Some(host) = previous_host {
                    progress.push(LifecycleProgress::TerminateHost(host));
                }
                previous_target_cleanup = Some((previous_active_version_id, previous_host_run));
                let pending_start_fetch_event_ids = failed_replaced_pending_events
                    .iter()
                    .filter_map(|event| match event {
                        ServiceWorkerPendingStartEvent::Fetch(event) => Some(event.event_id),
                        _ => None,
                    })
                    .collect::<HashSet<_>>();
                let pending_activation_fetch_event_ids = failed_replaced_activation_fetch_events
                    .iter()
                    .map(|event| event.event_id)
                    .collect::<HashSet<_>>();
                failed_replaced_fetch_completions = state
                    .pending_fetch_jobs
                    .iter()
                    .filter(|(event_id, job)| {
                        job.is_bound_to_owner(&previous_owner)
                            && !pending_start_fetch_event_ids.contains(event_id)
                            && !pending_activation_fetch_event_ids.contains(event_id)
                    })
                    .map(|(event_id, job)| ServiceWorkerFetchCompletion {
                        event_id: *event_id,
                        owner: ServiceWorkerRunOwner::new(
                            job.version_id(),
                            job.run_identity().clone(),
                        ),
                        result: ServiceWorkerFetchResult::Failure(
                            "service worker was replaced by a newer active worker".to_owned(),
                        ),
                    })
                    .collect();
                failed_replaced_fetch_completions.extend(
                    failed_replaced_activation_fetch_events
                        .into_iter()
                        .map(|event| ServiceWorkerFetchCompletion {
                            event_id: event.event_id,
                            owner: event.owner,
                            result: ServiceWorkerFetchResult::Failure(
                                "service worker was replaced by a newer active worker".to_owned(),
                            ),
                        }),
                );
            }
            if let Some((previous_active_version_id, previous_run)) = previous_target_cleanup {
                if let Some(run) = previous_run {
                    state.record_target_stopped(
                        previous_active_version_id,
                        run,
                        "replaced_by_newer_active_worker",
                    );
                }
                state.record_target_destroyed(previous_active_version_id);
            }
            if let Some(version) = state.versions.get_mut(&version_id) {
                change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Activating);
            }
            state.record_target_version_updated(version_id);
            change.replace_controller = previous_active_version_id
                .is_some_and(|previous_version_id| previous_version_id != version_id);
            progress.push(LifecycleProgress::FailReplacedWorkerEvents(Box::new((
                failed_replaced_pending_events,
                failed_replaced_fetch_completions,
            ))));
            progress
        });
        let snapshot = service_worker_registration_snapshot(
            state,
            state.registrations.get(&registration_id).unwrap(),
        );
        let pending_ready_jobs = std::mem::take(&mut state.pending_ready_jobs);
        for job in pending_ready_jobs {
            if job.registration_id == registration_id {
                job.publish_locked(state, snapshot.clone());
            } else {
                state.pending_ready_jobs.push(job);
            }
        }
        progress
    }
}
