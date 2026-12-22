//! Optional response bytes between the renderer producer and CDP projection.
//! A record owns a small lease, so later responses can evict an older body
//! even while its command turn or transport publication is still pending.
use std::sync::Arc;

use moli_bounded_buffer::{BoundedByteBuffer, ByteLimits, InsertOutcome};
use moli_page_types::{ScriptNetworkOutputItem, SubresourceResponseBody};
use parking_lot::Mutex;

#[derive(Debug)]
pub(crate) struct PendingBodies {
    next_id: u64,
    bodies: BoundedByteBuffer<u64, SubresourceResponseBody>,
}

impl PendingBodies {
    pub(super) fn new(limits: ByteLimits) -> Self {
        Self {
            next_id: 0,
            bodies: BoundedByteBuffer::new(limits),
        }
    }

    pub(super) fn set_limits(&mut self, limits: ByteLimits) {
        self.bodies.set_limits(limits);
    }

    pub(super) fn stage(
        store: &Arc<Mutex<Self>>,
        item: &mut ScriptNetworkOutputItem,
    ) -> Option<PendingBody> {
        let slot = item.observation_response_body_mut()?;
        if !slot.is_captured() || slot.retained_size_bytes() == 0 {
            return None;
        }
        let len = slot.len();
        let body = std::mem::replace(slot, SubresourceResponseBody::uncaptured(len));
        // A visible prefix may keep a larger allocation or disk file alive.
        let charge = body.retained_size_bytes();
        let mut state = store.lock();
        let id = state.next_id;
        state.next_id = id.checked_add(1).expect("pending response id overflow");
        let result = state.bodies.insert(id, body, charge);
        drop(state);
        match result {
            InsertOutcome::Stored { .. } => Some(PendingBody(Arc::new(Lease {
                id,
                store: store.clone(),
            }))),
            InsertOutcome::Rejected { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PendingBody(Arc<Lease>);

impl PartialEq for PendingBody {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PendingBody {
    pub(crate) fn restore(self, item: &mut ScriptNetworkOutputItem) {
        let body = self.0.store.lock().bodies.get(&self.0.id).cloned();
        if let Some(body) = body {
            let slot = item
                .observation_response_body_mut()
                .expect("lease belongs to a response");
            debug_assert_eq!(slot.len(), body.len());
            *slot = body;
        }
    }
}

#[derive(Debug)]
struct Lease {
    id: u64,
    store: Arc<Mutex<PendingBodies>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.store.lock().bodies.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::NetworkEventSubscription;
    use moli_page_types::{
        SubresourceBodyFinished, SubresourceBodyFinishedResult, SubresourceNetworkRequestHandle,
    };

    fn response(bytes: &[u8]) -> ScriptNetworkOutputItem {
        ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
            SubresourceBodyFinished::ready_after_streaming(
                SubresourceNetworkRequestHandle::new(1),
                SubresourceResponseBody::from_bytes(bytes.to_vec()),
            ),
        ))
    }

    #[test]
    fn pending_bodies_evict_only_bytes_and_release_cancelled_records() {
        let subscription = NetworkEventSubscription::default();
        let mut first = response(b"abc");
        assert!(subscription.stage_response_body(&mut first).is_none());
        assert!(first.observation_response_body_mut().unwrap().is_captured());
        subscription.set_inspector_capture_limits(5, 3);
        let one = subscription.stage_response_body(&mut first).unwrap();
        let mut next = response(b"def");
        let two = subscription.stage_response_body(&mut next).unwrap();
        one.restore(&mut first);
        let body = first.observation_response_body_mut().unwrap();
        assert_eq!(body.len(), 3);
        assert!(!body.is_captured());
        let ScriptNetworkOutputItem::SubresourceBodyFinished(first) = first else {
            unreachable!()
        };
        assert!(first.data_was_streamed());
        assert_eq!(first.handle().get(), 1);
        let mut rejected = response(b"oversized");
        assert!(subscription.stage_response_body(&mut rejected).is_none());
        assert!(
            !rejected
                .observation_response_body_mut()
                .unwrap()
                .is_captured()
        );
        assert_eq!(two.0.store.lock().bodies.used_bytes(), 3);
        let alias = two.clone();
        let store = alias.0.store.clone();
        drop(two);
        assert_eq!(store.lock().bodies.used_bytes(), 3);
        drop(alias);
        assert_eq!(store.lock().bodies.used_bytes(), 0);
    }

    #[test]
    fn pending_body_preserves_partial_failure_and_charges_the_whole_backing() {
        let observers = NetworkEventSubscription::default();
        observers.set_inspector_capture_limits(4, 4);
        let mut item = ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
            SubresourceBodyFinished::failed_with_partial_body(
                SubresourceNetworkRequestHandle::new(9),
                "aborted".to_owned(),
                SubresourceResponseBody::from_bytes(vec![0, 1, 2, 3]).prefix(2),
            ),
        ));
        let lease = observers.stage_response_body(&mut item).unwrap();
        assert_eq!(lease.0.store.lock().bodies.used_bytes(), 4);
        lease.restore(&mut item);
        assert_eq!(
            item.observation_response_body_mut()
                .unwrap()
                .materialize_bytes()
                .unwrap(),
            [0, 1]
        );
        let lease = observers.stage_response_body(&mut item).unwrap();
        observers.set_inspector_capture_limits(2, 2);
        lease.restore(&mut item);
        let ScriptNetworkOutputItem::SubresourceBodyFinished(done) = item else {
            unreachable!()
        };
        let SubresourceBodyFinishedResult::FailedWithPartialBody {
            error_text,
            partial_body,
        } = done.result()
        else {
            unreachable!()
        };
        assert_eq!(error_text, "aborted");
        assert!(!partial_body.is_captured());
        assert_eq!(partial_body.len(), 2);
    }
}
