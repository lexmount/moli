use std::collections::VecDeque;

use parking_lot::Mutex;

use super::service::ServiceWorkerRuntimeService;

// The lane belongs to the runtime. Borrow it at delivery so queued work only
// owns the payload and cannot keep the runtime alive through a back reference.
const COMPLETIONS_PER_TURN: usize = 64;

type ServiceWorkerCompletion = Box<dyn FnOnce(&ServiceWorkerRuntimeService) + Send>;

#[derive(Default)]
pub(super) struct ServiceWorkerServiceLane {
    state: Mutex<ServiceWorkerServiceLaneState>,
}

#[derive(Default)]
struct ServiceWorkerServiceLaneState {
    events: VecDeque<ServiceWorkerCompletion>,
    draining: bool,
}

struct ServiceWorkerServiceLaneDrain<'a>(&'a ServiceWorkerServiceLane);

impl Drop for ServiceWorkerServiceLaneDrain<'_> {
    fn drop(&mut self) {
        self.0.state.lock().draining = false;
    }
}

impl ServiceWorkerServiceLane {
    fn enqueue(&self, completion: impl FnOnce(&ServiceWorkerRuntimeService) + Send + 'static) {
        self.state.lock().events.push_back(Box::new(completion));
    }
}

impl ServiceWorkerRuntimeService {
    fn drain_service_lane_batch(&self) -> Option<usize> {
        let lane = self.service_lane();
        let events = {
            let mut state = lane.state.lock();
            // Every Page owner can receive the same service wake. Claim the
            // whole batch so a peer cannot deliver chunks or completion ahead
            // of a response head that is still being processed.
            if state.draining {
                return None;
            }
            state.draining = true;
            if state.events.len() <= COMPLETIONS_PER_TURN {
                std::mem::take(&mut state.events)
            } else {
                state.events.drain(..COMPLETIONS_PER_TURN).collect()
            }
        };
        let _drain = ServiceWorkerServiceLaneDrain(lane);
        let count = events.len();
        for complete in events {
            complete(self);
        }
        Some(count)
    }

    pub(crate) fn drain_service_lane(&self) -> usize {
        let Some(count) = self.drain_service_lane_batch() else {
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
        completion: impl FnOnce(&Self) + Send + 'static,
    ) {
        self.service_lane().enqueue(completion);
        self.signal_service_lane_wake();
    }

    pub(crate) fn pending_service_lane_event_count(&self) -> usize {
        self.service_lane().state.lock().events.len()
    }

    #[cfg(test)]
    pub(crate) fn keep_service_lane_ready_for_test(&self) -> tokio::sync::oneshot::Sender<()> {
        use tokio::sync::oneshot::{self, error::TryRecvError};

        fn enqueue_next(service: &ServiceWorkerRuntimeService, mut stop: oneshot::Receiver<()>) {
            service.service_lane().enqueue(move |service| {
                if matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
                    // The existing drain rearms arrivals made during its batch.
                    enqueue_next(service, stop);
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
    fn large_batches_yield_without_losing_order_or_the_next_wake() {
        let service = super::super::service::new_service_worker_runtime_service();
        let (wake, mut wakes) = service_worker_owner_wake_channel();
        service.add_owner_wake_sender(wake);
        let order = Arc::new(Mutex::new(Vec::new()));
        for index in 0..COMPLETIONS_PER_TURN * 2 + 1 {
            let order = order.clone();
            service
                .service_lane()
                .enqueue(move |_| order.lock().push(index));
        }
        for _ in 0..2 {
            assert_eq!(service.drain_service_lane(), COMPLETIONS_PER_TURN);
            assert!(matches!(
                wakes.try_recv(),
                Ok(ServiceWorkerRuntimeOwnerWake::ServiceLane)
            ));
        }
        assert_eq!(service.drain_service_lane(), 1);
        assert!(wakes.try_recv().is_err());
        assert!(
            order
                .lock()
                .iter()
                .copied()
                .eq(0..COMPLETIONS_PER_TURN * 2 + 1)
        );
    }

    #[test]
    fn concurrent_drains_preserve_service_worker_completion_order() {
        let service = super::super::service::new_service_worker_runtime_service();
        let order = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let first_order = Arc::clone(&order);
        service.service_lane().enqueue(move |_| {
            first_order.lock().push("head-start");
            entered_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            first_order.lock().push("head-end");
        });
        let first_owner = ServiceWorkerRuntimeService::clone(&service);
        let first = std::thread::spawn(move || first_owner.drain_service_lane_batch());
        entered_rx.recv().unwrap();

        let next_order = Arc::clone(&order);
        service
            .service_lane()
            .enqueue(move |_| next_order.lock().push("chunk"));
        let peer = service.drain_service_lane_batch();
        let before_resume = order.lock().clone();
        resume_tx.send(()).unwrap();
        let first_count = first.join().unwrap();

        assert_eq!(peer, None, "a peer must leave the in-flight batch alone");
        assert_eq!(before_resume, ["head-start"]);
        assert_eq!(first_count, Some(1));
        assert_eq!(service.pending_service_lane_event_count(), 1);
        assert_eq!(service.drain_service_lane_batch(), Some(1));
        assert_eq!(*order.lock(), ["head-start", "head-end", "chunk"]);
    }

    #[test]
    fn reentrant_drain_defers_arrivals_and_rearms_the_owner_wake() {
        let owner = super::super::service::new_service_worker_runtime_service();
        let service = ServiceWorkerRuntimeService::clone(&owner);
        let (wake_tx, mut wake_rx) = service_worker_owner_wake_channel();
        service.add_owner_wake_sender(wake_tx);
        let order = Arc::new(Mutex::new(Vec::new()));
        let nested_order = Arc::clone(&order);
        service.service_lane().enqueue(move |nested_service| {
            nested_order.lock().push("head-start");
            let chunk_order = Arc::clone(&nested_order);
            nested_service
                .service_lane()
                .enqueue(move |_| chunk_order.lock().push("chunk"));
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
