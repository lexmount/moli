use crate::service_worker_request_ids::ServiceWorkerClientQueryRequestId;

use super::*;

impl ServiceWorkerRuntimeService {
    pub(super) fn finish_worker_skip_waiting_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) {
        let progress = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get_mut(&version_id) else {
                return;
            };
            if version.registration_id != registration_id {
                return;
            }
            version.skip_waiting_requested = true;
            let Some(registration) = state.registrations.get(&registration_id) else {
                return;
            };
            if registration.waiting_version_id != Some(version_id) {
                return;
            }
            self.activation_progress_for_registration_if_ready_locked(&mut state, registration_id)
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
    }

    #[cfg(test)]
    pub(super) fn finish_worker_clients_claim_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
    ) {
        self.claim_clients_for_version(registration_id, version_id, None);
    }

    pub(super) fn finish_worker_clients_claim_request(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        request_id: ServiceWorkerClientQueryRequestId,
    ) {
        let (version_id, run) = owner.into_parts();
        self.claim_clients_for_version(registration_id, version_id, Some(&run));
        // During activation the service records the deferred claim so an
        // activate event can await it without waiting on itself.
        self.finish_client_query(
            version_id,
            run,
            ServiceWorkerClientQueryResult {
                request_id,
                clients: Vec::new(),
            },
        );
    }

    pub(super) fn claim_clients_locked(
        &self,
        state: &mut ServiceWorkerRuntimeState,
        registration_id: ServiceWorkerRegistrationId,
    ) -> Vec<LifecycleProgress> {
        claim_live_scope_clients_locked(state, registration_id)
            .into_iter()
            .flat_map(|id| {
                if state
                    .registrations
                    .get(&id)
                    .is_some_and(|registration| registration.pending_unregistration)
                {
                    self.unregistration_progress_for_registration_if_ready_locked(state, id)
                } else {
                    self.activation_progress_for_registration_if_ready_locked(state, id)
                }
            })
            .collect()
    }

    fn claim_clients_for_version(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        version_id: ServiceWorkerVersionId,
        run: Option<&RendererServiceWorkerRunIdentity>,
    ) {
        let progress = {
            let mut state = self.inner.state.lock();
            let Some(version) = state.versions.get(&version_id) else {
                return;
            };
            if version.registration_id != registration_id
                || run.is_some_and(|run| &version.run != run)
            {
                return;
            }
            let Some(registration) = state.registrations.get(&registration_id) else {
                return;
            };
            if registration.active_version_id == Some(version_id) {
                self.claim_clients_locked(&mut state, registration_id)
            } else {
                let should_defer_claim = registration.waiting_version_id == Some(version_id)
                    && version.lifecycle_state == ServiceWorkerVersionLifecycleState::Activating;
                if should_defer_claim && let Some(version) = state.versions.get_mut(&version_id) {
                    version.clients_claim_requested = true;
                }
                Vec::new()
            }
        };
        for progress in progress {
            self.run_lifecycle_progress(progress);
        }
    }
}
