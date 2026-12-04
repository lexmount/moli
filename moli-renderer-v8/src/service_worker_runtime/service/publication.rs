use super::*;
use crate::types::{ServiceWorkerLifecycleNotification, ServiceWorkerRegistrationChange};

#[derive(Default)]
pub(super) struct RegistrationLifecycleChange {
    worker_states: Vec<(ServiceWorkerVersionId, ServiceWorkerVersionLifecycleState)>,
    pub(super) install_started: Option<Vec<ServiceWorkerRegisterJob>>,
    pub(super) replace_controller: bool,
    cleared: bool,
}

impl RegistrationLifecycleChange {
    pub(super) fn set_worker_state(
        &mut self,
        version: &mut ServiceWorkerVersion,
        lifecycle_state: ServiceWorkerVersionLifecycleState,
    ) {
        if version.lifecycle_state == lifecycle_state {
            return;
        }
        version.lifecycle_state = lifecycle_state;
        if let Some((_, state)) = self
            .worker_states
            .iter_mut()
            .find(|(id, _)| *id == version.id)
        {
            *state = lifecycle_state;
        } else {
            self.worker_states.push((version.id, lifecycle_state));
        }
    }
}

#[derive(PartialEq, Eq)]
struct RegistrationAttributes {
    installing: Option<ServiceWorkerVersionId>,
    waiting: Option<ServiceWorkerVersionId>,
    active: Option<ServiceWorkerVersionId>,
    update_via_cache: ServiceWorkerUpdateViaCache,
}

impl ServiceWorkerRuntimeState {
    fn registration_attributes(
        &self,
        id: ServiceWorkerRegistrationId,
    ) -> Option<RegistrationAttributes> {
        let registration = self.registrations.get(&id)?;
        Some(RegistrationAttributes {
            installing: published_installing_version(self, registration).map(|version| version.id),
            waiting: registration.waiting_version_id,
            active: registration.active_version_id,
            update_via_cache: registration.update_via_cache,
        })
    }

    /// Commit the observable effects of a registry edit while holding the
    /// registry lock. A failed install can roll back its phase and state
    /// before any Window sees the result.
    pub(super) fn commit_registration_lifecycle<T>(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        edit: impl FnOnce(&mut Self, &mut RegistrationLifecycleChange) -> T,
    ) -> T {
        let before = self.registration_attributes(registration_id);
        let mut change = RegistrationLifecycleChange::default();
        let result = edit(self, &mut change);
        let worker_states = change
            .worker_states
            .into_iter()
            .map(|(id, state)| (id, state.as_str()))
            .collect::<Vec<_>>();
        let mut events = Vec::new();
        if change.install_started.is_some() {
            events.push(ServiceWorkerLifecycleClientEvent::UpdateFound);
        }
        events.extend(worker_states.iter().map(|&(version_id, _)| {
            ServiceWorkerLifecycleClientEvent::WorkerStateChanged { version_id }
        }));

        let attributes_changed =
            change.cleared || before != self.registration_attributes(registration_id);
        if let Some(callbacks) = change.install_started {
            // Existing objects expose installing in Promise reactions. The
            // callbacks can attach listeners before updatefound is dispatched.
            self.publish_registration_lifecycle(registration_id, true, false, &worker_states, &[]);
            if let Some(registration) = self.registrations.get(&registration_id) {
                let snapshot = service_worker_registration_snapshot(self, registration);
                ServiceWorkerRegisterJob::publish_locked(self, callbacks, snapshot);
            }
            self.publish_registration_lifecycle(registration_id, false, false, &[], &events);
        } else if change.replace_controller {
            // controllerchange observes the new active phase and Worker state.
            // Worker statechange callbacks follow controllerchange.
            self.publish_registration_lifecycle(
                registration_id,
                attributes_changed,
                false,
                &worker_states,
                &[],
            );
            publish_controller_change_for_controlled_clients_locked(self, registration_id);
            self.publish_registration_lifecycle(registration_id, false, false, &[], &events);
        } else if attributes_changed || !events.is_empty() {
            self.publish_registration_lifecycle(
                registration_id,
                attributes_changed,
                change.cleared,
                &worker_states,
                &events,
            );
        }
        result
    }

    pub(in crate::service_worker_runtime) fn remove_registration(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
    ) {
        self.commit_registration_lifecycle(registration_id, |state, change| {
            let Some(registration) = state.registrations.get_mut(&registration_id) else {
                return;
            };
            change.cleared = true;
            for version_id in [
                registration.installing_version_id.take(),
                registration.waiting_version_id.take(),
                registration.active_version_id.take(),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(version) = state.versions.get_mut(&version_id) {
                    change.set_worker_state(version, ServiceWorkerVersionLifecycleState::Redundant);
                }
            }
        });
        self.registrations.remove(&registration_id);
        self.lifecycle_subscriptions.remove(&registration_id);
    }

    pub(super) fn publish_registration_lifecycle(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        attributes_changed: bool,
        cleared: bool,
        worker_states: &[(ServiceWorkerVersionId, &'static str)],
        events: &[ServiceWorkerLifecycleClientEvent],
    ) {
        let Some(registration) = self.registrations.get(&registration_id) else {
            return;
        };
        if !self.lifecycle_subscriptions.contains_key(&registration_id) {
            return;
        }
        let attributes = attributes_changed
            .then(|| Arc::new(service_worker_registration_snapshot(self, registration)));
        let subscriptions = self
            .lifecycle_subscriptions
            .get_mut(&registration_id)
            .unwrap();
        subscriptions.retain(|subscription| {
            let Some(window) = subscription.upgrade() else {
                return false;
            };
            window
                .sender
                .send_service_worker_lifecycle(ServiceWorkerLifecycleNotification {
                    window: Arc::downgrade(&window.window),
                    storage_key: registration.storage_key.clone(),
                    change: ServiceWorkerRegistrationChange {
                        registration_id,
                        attributes: attributes.clone(),
                        cleared,
                        worker_states: worker_states.to_vec(),
                        events: events.to_vec(),
                    },
                })
                .is_ok()
        });
    }
}
