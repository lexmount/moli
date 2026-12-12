use super::{
    ids::ServiceWorkerRegistrationId,
    registration::ServiceWorkerRegistration,
    state::{LifecycleProgress, ServiceWorkerRuntimeState},
};

pub(super) const SERVICE_WORKER_REGISTRATION_DELETED_FETCH_ERROR: &str =
    "service worker registration was deleted";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ServiceWorkerPendingClearPhase {
    NotPending,
    WaitingForControllees,
    WaitingForEvents,
    ReadyToClear,
}

impl ServiceWorkerPendingClearPhase {
    pub(super) fn as_str(self) -> Option<&'static str> {
        match self {
            Self::NotPending => None,
            Self::WaitingForControllees => Some("waiting-for-controllees"),
            Self::WaitingForEvents => Some("waiting-for-events"),
            Self::ReadyToClear => Some("ready-to-clear"),
        }
    }
}

pub(super) fn registration_ready_to_delete_locked(
    state: &ServiceWorkerRuntimeState,
    registration: &ServiceWorkerRegistration,
) -> bool {
    pending_clear_phase_for_registration_locked(state, registration)
        == ServiceWorkerPendingClearPhase::ReadyToClear
}

pub(super) fn pending_clear_phase_for_registration_locked(
    state: &ServiceWorkerRuntimeState,
    registration: &ServiceWorkerRegistration,
) -> ServiceWorkerPendingClearPhase {
    if !registration.pending_unregistration {
        return ServiceWorkerPendingClearPhase::NotPending;
    }
    if !registration.controlled_client_ids.is_empty() {
        return ServiceWorkerPendingClearPhase::WaitingForControllees;
    }
    if state
        .versions
        .values()
        .filter(|version| version.registration_id == registration.id)
        .any(|version| version.has_pending_events())
    {
        return ServiceWorkerPendingClearPhase::WaitingForEvents;
    }
    ServiceWorkerPendingClearPhase::ReadyToClear
}

pub(super) fn execute_pending_clear_locked(
    state: &mut ServiceWorkerRuntimeState,
    registration_id: ServiceWorkerRegistrationId,
) -> Vec<LifecycleProgress> {
    state.remove_registration(registration_id);
    state
        .notification_records
        .retain(|record| record.registration_id != registration_id);
    state.push_subscriptions.remove(&registration_id);
    state
        .sync_registrations
        .retain(|(record_registration_id, _), _| *record_registration_id != registration_id);
    state
        .periodic_sync_registrations
        .retain(|(record_registration_id, _), _| *record_registration_id != registration_id);

    // Include redundant versions that no longer occupy a registration slot.
    // Their fetch jobs still need the version record to identify the owner.
    let mut progress = state
        .pending_fetch_jobs
        .extract_if(|_, job| {
            state
                .versions
                .get(&job.version_id())
                .is_some_and(|version| version.registration_id == registration_id)
        })
        .map(|(_, job)| {
            LifecycleProgress::FetchFailed(Box::new((
                job,
                SERVICE_WORKER_REGISTRATION_DELETED_FETCH_ERROR.to_owned(),
            )))
        })
        .collect::<Vec<_>>();
    let version_ids = state
        .versions
        .iter()
        .filter(|(_, version)| version.registration_id == registration_id)
        .map(|(version_id, _)| *version_id)
        .collect::<Vec<_>>();
    for version_id in version_ids {
        state.remove_version_and_release_waiters(version_id, &mut progress);
    }
    progress
}
