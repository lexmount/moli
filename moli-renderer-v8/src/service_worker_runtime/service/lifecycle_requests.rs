use crate::service_worker_request_ids::{
    ServiceWorkerClientQueryRequestId, ServiceWorkerSkipWaitingRequestId,
};

use super::*;

impl ServiceWorkerRuntimeService {
    pub(super) fn finish_worker_skip_waiting_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        request_id: ServiceWorkerSkipWaitingRequestId,
    ) {
        let (host, progress) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&owner.version_id()) else {
                return;
            };
            if version.registration_id != registration_id || version.run != *owner.run_identity() {
                return;
            }
            let host = match &version.running_state {
                ServiceWorkerVersionRunningState::Starting { host }
                | ServiceWorkerVersionRunningState::Running { host } => host.clone(),
                ServiceWorkerVersionRunningState::Stopped => return,
            };
            version.skip_waiting_requested = true;
            let progress = self
                .activation_progress_for_registration_if_ready_locked(&mut state, registration_id);
            (host, progress)
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
        host.dispatch_skip_waiting_result(request_id);
    }

    pub(super) fn finish_clients_claim_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        request_id: ServiceWorkerClientQueryRequestId,
    ) {
        let (host, progress) = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get(&owner.version_id()) else {
                return;
            };
            if version.run != *owner.run_identity() {
                return;
            }
            let host = match &version.running_state {
                ServiceWorkerVersionRunningState::Starting { host }
                | ServiceWorkerVersionRunningState::Running { host } => host.clone(),
                ServiceWorkerVersionRunningState::Stopped => return,
            };
            let progress =
                self.claim_clients_locked(&mut state, registration_id, owner.version_id());
            (host, progress)
        };
        let claimed = progress.is_some();
        for progress in progress.into_iter().flatten() {
            self.run_lifecycle_progress(progress);
        }
        host.dispatch_clients_claim_result(request_id, claimed);
    }

    #[cfg(test)]
    pub(super) fn finish_worker_clients_claim_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) {
        let progress =
            self.claim_clients_locked(&mut self.inner.state.lock(), registration_id, version_id);
        for progress in progress.into_iter().flatten() {
            self.run_lifecycle_progress(progress);
        }
    }

    fn claim_clients_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) -> Option<Vec<LifecycleProgress>> {
        let version = state.versions.get(&version_id)?;
        let registration = state.registrations.get(&registration_id)?;
        if version.registration_id != registration_id
            || registration.active_version_id != Some(version_id)
            || !matches!(
                version.lifecycle_state,
                ServiceWorkerVersionLifecycleState::Activating
                    | ServiceWorkerVersionLifecycleState::Activated
            )
        {
            return None;
        }
        let changed_registration_ids = claim_live_scope_clients_locked(state, registration_id);
        let mut progress = Vec::new();
        for changed_registration_id in changed_registration_ids {
            if state
                .registrations
                .get(&changed_registration_id)
                .is_some_and(|registration| registration.pending_unregistration)
            {
                progress.extend(
                    self.unregistration_progress_for_registration_if_ready_locked(
                        state,
                        changed_registration_id,
                    ),
                );
            } else {
                progress.extend(self.activation_progress_for_registration_if_ready_locked(
                    state,
                    changed_registration_id,
                ));
            }
        }
        Some(progress)
    }
}
