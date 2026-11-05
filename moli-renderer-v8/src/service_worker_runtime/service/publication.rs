use super::super::object_info::{
    ServiceWorkerObjectInfo, ServiceWorkerObjectObservation, ServiceWorkerRegistrationObjectInfo,
};
use super::super::state::ServiceWorkerRegistrationSubscription;
use super::*;
use crate::types::{
    ServiceWorkerLifecycleNotification, ServiceWorkerObjectStateChange,
    ServiceWorkerRegistrationChange, ServiceWorkerWindowSubscription,
};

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

type WindowWorkerStateChanges =
    HashMap<*const ServiceWorkerWindowSubscription, Vec<Arc<ServiceWorkerObjectStateChange>>>;

#[derive(Default)]
pub(super) struct RegistrationPublication<'a> {
    pub(super) attributes_changed: bool,
    pub(super) cleared: bool,
    pub(super) update_found: bool,
    pub(super) apply_worker_states: Option<&'a WindowWorkerStateChanges>,
    pub(super) dispatch_worker_events: Option<&'a WindowWorkerStateChanges>,
}

impl ServiceWorkerRuntimeState {
    pub(in crate::service_worker_runtime) fn export_registration(
        &mut self,
        snapshot: Arc<ServiceWorkerRegistrationSnapshot>,
        window: Option<&Arc<ServiceWorkerWindowSubscription>>,
    ) -> ServiceWorkerRegistrationObjectInfo {
        let subscription = window
            .and_then(|window| self.registration_subscription(snapshot.registration_id(), window));
        registration_object_info(snapshot, subscription)
    }

    pub(super) fn export_worker(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        snapshot: ServiceWorkerVersionSnapshot,
        window: &Arc<ServiceWorkerWindowSubscription>,
    ) -> ServiceWorkerObjectInfo {
        let info = ServiceWorkerObjectInfo::new(snapshot);
        if let Some(subscription) = self.registration_subscription(registration_id, window) {
            subscription.observe_worker(info.snapshot.version_id(), &info.observation);
        }
        info
    }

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
        // Capture the recipients before exporting any new objects. The state
        // applied before controllerchange and the later statechange event must
        // address the same observations, even if another object is exported
        // between those two tasks.
        let worker_changes = self.worker_state_changes(registration_id, &change.worker_states);
        let attributes_changed =
            change.cleared || before != self.registration_attributes(registration_id);
        let mut worker_events = change
            .worker_states
            .iter()
            .map(|&(version_id, state)| {
                ServiceWorkerLifecycleClientEvent::WorkerStateChanged(Arc::new(
                    ServiceWorkerObjectStateChange {
                        version_id,
                        state,
                        observers: Vec::new(),
                    },
                ))
            })
            .collect::<Vec<_>>();
        if let Some(callbacks) = change.install_started {
            self.publish_worker_registration_lifecycle(registration_id, Vec::new());
            // Existing objects expose installing in Promise reactions. The
            // callbacks can attach listeners before updatefound is dispatched.
            self.publish_registration_lifecycle(
                registration_id,
                RegistrationPublication {
                    attributes_changed: true,
                    apply_worker_states: Some(&worker_changes),
                    ..Default::default()
                },
            );
            if let Some(registration) = self.registrations.get(&registration_id) {
                let snapshot = service_worker_registration_snapshot(self, registration);
                ServiceWorkerRegisterJob::publish_locked(self, callbacks, snapshot);
            }
            worker_events.insert(0, ServiceWorkerLifecycleClientEvent::UpdateFound);
            self.publish_worker_registration_lifecycle(registration_id, worker_events);
            self.publish_registration_lifecycle(
                registration_id,
                RegistrationPublication {
                    update_found: true,
                    dispatch_worker_events: Some(&worker_changes),
                    ..Default::default()
                },
            );
        } else if change.replace_controller {
            self.publish_worker_registration_lifecycle(registration_id, worker_events);
            // controllerchange observes the new active phase and Worker state.
            // Worker statechange callbacks follow controllerchange.
            self.publish_registration_lifecycle(
                registration_id,
                RegistrationPublication {
                    attributes_changed,
                    apply_worker_states: Some(&worker_changes),
                    ..Default::default()
                },
            );
            publish_controller_change_for_controlled_clients_locked(self, registration_id);
            self.publish_registration_lifecycle(
                registration_id,
                RegistrationPublication {
                    dispatch_worker_events: Some(&worker_changes),
                    ..Default::default()
                },
            );
        } else if attributes_changed || !worker_changes.is_empty() || !worker_events.is_empty() {
            self.publish_worker_registration_lifecycle(registration_id, worker_events);
            self.publish_registration_lifecycle(
                registration_id,
                RegistrationPublication {
                    attributes_changed,
                    cleared: change.cleared,
                    apply_worker_states: Some(&worker_changes),
                    dispatch_worker_events: Some(&worker_changes),
                    ..Default::default()
                },
            );
        }
        result
    }

    fn publish_worker_registration_lifecycle(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        events: Vec<ServiceWorkerLifecycleClientEvent>,
    ) {
        for delivery in registration_notifications_locked(self, registration_id, events) {
            delivery.send();
        }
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
        if self.registrations.remove(&registration_id).is_some() {
            self.registration_removals += 1;
            self.publish_ready_registrations();
        }
        self.lifecycle_subscriptions.remove(&registration_id);
    }

    fn worker_state_changes(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        states: &[(ServiceWorkerVersionId, ServiceWorkerVersionLifecycleState)],
    ) -> WindowWorkerStateChanges {
        let mut changes = WindowWorkerStateChanges::new();
        if states.is_empty() {
            return changes;
        }
        if let Some(subscriptions) = self.lifecycle_subscriptions.get_mut(&registration_id) {
            subscriptions.retain_mut(|subscription| {
                if subscription.window.strong_count() == 0 {
                    return false;
                }
                subscription
                    .workers
                    .retain(|(_, observer)| observer.strong_count() != 0);
                for &(version_id, state) in states {
                    let observers: Vec<_> = subscription
                        .workers
                        .iter()
                        .filter(|(id, _)| *id == version_id)
                        .map(|(_, observer)| observer.clone())
                        .collect();
                    if !observers.is_empty() {
                        changes
                            .entry(subscription.window.as_ptr())
                            .or_default()
                            .push(Arc::new(ServiceWorkerObjectStateChange {
                                version_id,
                                state,
                                observers,
                            }));
                    }
                }
                true
            });
        }
        changes
    }

    pub(super) fn publish_registration_lifecycle(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        publication: RegistrationPublication<'_>,
    ) {
        let Some(registration) = self.registrations.get(&registration_id) else {
            return;
        };
        if !self.lifecycle_subscriptions.contains_key(&registration_id) {
            return;
        }
        let snapshot = publication
            .attributes_changed
            .then(|| Arc::new(service_worker_registration_snapshot(self, registration)));
        let subscriptions = self
            .lifecycle_subscriptions
            .get_mut(&registration_id)
            .unwrap();
        subscriptions.retain_mut(|subscription| {
            let Some(window) = subscription.window.upgrade() else {
                return false;
            };
            let window_key = Arc::as_ptr(&window);
            let worker_states = publication
                .apply_worker_states
                .and_then(|changes| changes.get(&window_key))
                .cloned()
                .unwrap_or_default();
            let mut events = Vec::new();
            if publication.update_found {
                events.push(ServiceWorkerLifecycleClientEvent::UpdateFound);
            }
            if let Some(changes) = publication
                .dispatch_worker_events
                .and_then(|changes| changes.get(&window_key))
            {
                events.extend(
                    changes
                        .iter()
                        .cloned()
                        .map(ServiceWorkerLifecycleClientEvent::WorkerStateChanged),
                );
            }
            if snapshot.is_none()
                && !publication.cleared
                && worker_states.is_empty()
                && events.is_empty()
            {
                return true;
            }
            let attributes = snapshot
                .as_ref()
                .map(|snapshot| registration_object_info(snapshot.clone(), Some(subscription)));
            window
                .sender
                .send_service_worker_lifecycle(ServiceWorkerLifecycleNotification {
                    window: Arc::downgrade(&window.receiver),
                    storage_key: registration.storage_key.clone(),
                    change: ServiceWorkerRegistrationChange {
                        registration_id,
                        attributes,
                        cleared: publication.cleared,
                        worker_states,
                        events,
                    },
                })
                .is_ok()
        });
    }
}

fn registration_object_info(
    snapshot: Arc<ServiceWorkerRegistrationSnapshot>,
    mut subscription: Option<&mut ServiceWorkerRegistrationSubscription>,
) -> ServiceWorkerRegistrationObjectInfo {
    ServiceWorkerRegistrationObjectInfo::new(snapshot, |version| {
        let observation = Arc::new(ServiceWorkerObjectObservation);
        if let Some(subscription) = subscription.as_deref_mut() {
            subscription.observe_worker(version.version_id(), &observation);
        }
        observation
    })
}
