use std::sync::Arc;

use super::{ServiceWorkerRegistrationSnapshot, ServiceWorkerVersionSnapshot};

/// Identity of one delivery of a Worker to a Window. The registry observes
/// this endpoint weakly, while the queued result or published object owns it.
#[derive(Debug)]
pub(crate) struct ServiceWorkerObjectObservation;

#[derive(Clone, Debug)]
pub(crate) struct ServiceWorkerObjectInfo {
    pub(crate) snapshot: ServiceWorkerVersionSnapshot,
    pub(crate) observation: Arc<ServiceWorkerObjectObservation>,
}

impl ServiceWorkerObjectInfo {
    pub(crate) fn new(snapshot: ServiceWorkerVersionSnapshot) -> Self {
        Self {
            snapshot,
            observation: Arc::new(ServiceWorkerObjectObservation),
        }
    }
}

/// Registration data can be shared across Windows. Its worker endpoints are
/// created for each delivery, at the same time as their initial snapshots.
#[derive(Clone, Debug)]
pub(crate) struct ServiceWorkerRegistrationObjectInfo {
    pub(crate) snapshot: Arc<ServiceWorkerRegistrationSnapshot>,
    pub(crate) installing: Option<Arc<ServiceWorkerObjectObservation>>,
    pub(crate) waiting: Option<Arc<ServiceWorkerObjectObservation>>,
    pub(crate) active: Option<Arc<ServiceWorkerObjectObservation>>,
}

impl ServiceWorkerRegistrationObjectInfo {
    pub(super) fn new(
        snapshot: Arc<ServiceWorkerRegistrationSnapshot>,
        mut observe: impl FnMut(&ServiceWorkerVersionSnapshot) -> Arc<ServiceWorkerObjectObservation>,
    ) -> Self {
        Self {
            installing: snapshot.installing().map(&mut observe),
            waiting: snapshot.waiting().map(&mut observe),
            active: snapshot.active().map(observe),
            snapshot,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_binding_test(snapshot: ServiceWorkerRegistrationSnapshot) -> Self {
        Self::new(Arc::new(snapshot), |_| {
            Arc::new(ServiceWorkerObjectObservation)
        })
    }
}
