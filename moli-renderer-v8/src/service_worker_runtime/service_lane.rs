use std::collections::VecDeque;

use parking_lot::Mutex;

use super::{
    service::ServiceWorkerRuntimeService, start_completion::ServiceWorkerRuntimeCompletion,
};

#[derive(Default)]
pub(super) struct ServiceWorkerServiceLane {
    state: Mutex<ServiceWorkerServiceLaneState>,
}

#[derive(Default)]
struct ServiceWorkerServiceLaneState {
    events: VecDeque<ServiceWorkerServiceLaneEvent>,
    draining: bool,
}

struct ServiceWorkerServiceLaneDrain<'a>(&'a ServiceWorkerServiceLane);

impl Drop for ServiceWorkerServiceLaneDrain<'_> {
    fn drop(&mut self) {
        self.0.state.lock().draining = false;
    }
}

enum ServiceWorkerServiceLaneEvent {
    Completion(Box<ServiceWorkerRuntimeCompletion>),
    #[cfg(test)]
    Callback(Box<dyn FnOnce() + Send>),
    RouterRules {
        runtime: super::state::WeakServiceWorkerRuntimeService,
        host: super::host::SharedRendererServiceWorkerHost,
        request_id: u64,
        rules: Vec<super::static_router::RouterRule>,
    },
}

impl ServiceWorkerServiceLane {
    pub(super) fn enqueue_completion(&self, completion: ServiceWorkerRuntimeCompletion) {
        self.state
            .lock()
            .events
            .push_back(ServiceWorkerServiceLaneEvent::Completion(Box::new(
                completion,
            )));
    }

    #[cfg(test)]
    fn enqueue_callback(&self, callback: impl FnOnce() + Send + 'static) {
        self.state
            .lock()
            .events
            .push_back(ServiceWorkerServiceLaneEvent::Callback(Box::new(callback)));
    }

    pub(super) fn drain(&self) -> Option<usize> {
        let events = {
            let mut state = self.state.lock();
            // Every Page owner can receive the same service wake. Claim the
            // whole batch so a peer cannot deliver chunks or completion ahead
            // of a response head that is still being processed.
            if state.draining {
                return None;
            }
            state.draining = true;
            std::mem::take(&mut state.events)
        };
        let _drain = ServiceWorkerServiceLaneDrain(self);
        let count = events.len();
        for event in events {
            match event {
                ServiceWorkerServiceLaneEvent::Completion(completion) => completion.complete(),
                #[cfg(test)]
                ServiceWorkerServiceLaneEvent::Callback(callback) => callback(),
                ServiceWorkerServiceLaneEvent::RouterRules {
                    runtime,
                    host,
                    request_id,
                    rules,
                } => {
                    if let Some(runtime) = runtime.upgrade() {
                        let result = runtime.register_router_rules(host.run_owner(), rules);
                        host.dispatch_router_rules_result(request_id, result);
                    }
                }
            }
        }
        Some(count)
    }

    pub(super) fn pending_count(&self) -> usize {
        self.state.lock().events.len()
    }
}

impl ServiceWorkerRuntimeService {
    pub(super) fn enqueue_router_rules_registration(
        &self,
        host: super::host::SharedRendererServiceWorkerHost,
        request_id: u64,
        rules: Vec<super::static_router::RouterRule>,
    ) {
        self.service_lane().state.lock().events.push_back(
            ServiceWorkerServiceLaneEvent::RouterRules {
                runtime: self.downgrade(),
                host,
                request_id,
                rules,
            },
        );
        self.signal_service_lane_wake();
    }
    pub(crate) fn drain_service_lane(&self) -> usize {
        let Some(count) = self.service_lane().drain() else {
            return 0;
        };
        // A peer may consume its wake while another owner is draining. Rearm
        // arrivals after releasing the claim, keeping each batch bounded.
        if self.pending_service_lane_event_count() > 0 {
            self.signal_service_lane_wake();
        }
        count
    }

    pub(super) fn enqueue_service_lane_completion(
        &self,
        completion: ServiceWorkerRuntimeCompletion,
    ) {
        self.service_lane().enqueue_completion(completion);
    }

    pub(crate) fn pending_service_lane_event_count(&self) -> usize {
        self.service_lane().pending_count()
    }

    #[cfg(test)]
    pub(crate) fn keep_service_lane_ready_for_test(&self) -> tokio::sync::oneshot::Sender<()> {
        use tokio::sync::oneshot::{self, error::TryRecvError};

        fn enqueue_next(service: &ServiceWorkerRuntimeService, mut stop: oneshot::Receiver<()>) {
            let weak_service = service.downgrade();
            service.service_lane().enqueue_callback(move || {
                if matches!(stop.try_recv(), Err(TryRecvError::Empty))
                    && let Some(service) = weak_service.upgrade()
                {
                    // The existing drain rearms arrivals made during its batch.
                    enqueue_next(&service, stop);
                }
            });
        }

        let (stop, receiver) = oneshot::channel();
        enqueue_next(self, receiver);
        self.signal_service_lane_wake();
        stop
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::*;
    use crate::service_worker_runtime::{
        ServiceWorkerRuntimeOwnerWake, service_worker_owner_wake_channel,
    };

    #[test]
    fn concurrent_drains_preserve_service_worker_completion_order() {
        let lane = Arc::new(ServiceWorkerServiceLane::default());
        let order = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let first_order = Arc::clone(&order);
        lane.enqueue_callback(move || {
            first_order.lock().push("head-start");
            entered_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            first_order.lock().push("head-end");
        });
        let first_lane = Arc::clone(&lane);
        let first = std::thread::spawn(move || first_lane.drain());
        entered_rx.recv().unwrap();

        let next_order = Arc::clone(&order);
        lane.enqueue_callback(move || next_order.lock().push("chunk"));
        let peer = lane.drain();
        let before_resume = order.lock().clone();
        resume_tx.send(()).unwrap();
        let first_count = first.join().unwrap();

        assert_eq!(peer, None, "a peer must leave the in-flight batch alone");
        assert_eq!(before_resume, ["head-start"]);
        assert_eq!(first_count, Some(1));
        assert_eq!(lane.pending_count(), 1);
        assert_eq!(lane.drain(), Some(1));
        assert_eq!(*order.lock(), ["head-start", "head-end", "chunk"]);
    }

    #[test]
    fn reentrant_drain_defers_arrivals_and_rearms_the_owner_wake() {
        let owner = super::super::service::new_service_worker_runtime_service();
        let service = ServiceWorkerRuntimeService::clone(&owner);
        let (wake_tx, mut wake_rx) = service_worker_owner_wake_channel();
        service.add_owner_wake_sender(wake_tx);
        let order = Arc::new(Mutex::new(Vec::new()));
        let nested_service = service.clone();
        let nested_order = Arc::clone(&order);
        service.service_lane().enqueue_callback(move || {
            nested_order.lock().push("head-start");
            let chunk_order = Arc::clone(&nested_order);
            nested_service
                .service_lane()
                .enqueue_callback(move || chunk_order.lock().push("chunk"));
            assert_eq!(nested_service.drain_service_lane(), 0);
            nested_order.lock().push("head-end");
        });

        assert_eq!(service.drain_service_lane(), 1);
        assert_eq!(*order.lock(), ["head-start", "head-end"]);
        assert!(matches!(
            wake_rx.try_recv(),
            Ok(ServiceWorkerRuntimeOwnerWake::ServiceLane)
        ));
        assert_eq!(service.pending_service_lane_event_count(), 1);
        assert_eq!(service.drain_service_lane(), 1);
        assert_eq!(*order.lock(), ["head-start", "head-end", "chunk"]);
        assert!(wake_rx.try_recv().is_err(), "an empty lane needs no wake");
    }
}
