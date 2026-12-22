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
    // Page queries outlive event delivery. Each response has its own entry
    // even when a frame loads the same URL again.
    page_sources: BoundedByteBuffer<u64, PageSource>,
}

/// Charge the backing immediately, including while its renderer task is
/// queued. The report can follow the weak reference only after publication.
#[derive(Debug)]
struct PageSource {
    body: Arc<SubresourceResponseBody>,
    pending_marker: Option<SubresourceResponseBody>,
}

impl PendingBodies {
    pub(super) fn new() -> Self {
        let disabled = ByteLimits::new(0, 0);
        Self {
            next_id: 0,
            bodies: BoundedByteBuffer::new(disabled),
            page_sources: BoundedByteBuffer::new(disabled),
        }
    }

    pub(super) fn set_limits(&mut self, limits: ByteLimits) {
        self.bodies.set_limits(limits);
    }

    pub(super) fn set_page_resource_budget(&mut self, bytes: usize) {
        self.page_sources.set_limits(ByteLimits::new(bytes, bytes));
    }

    pub(super) fn stage(
        store: &Arc<Mutex<Self>>,
        item: &mut ScriptNetworkOutputItem,
    ) -> Option<PendingBody> {
        // Partial failures have no searchable response. Streaming transfers
        // use the inspector's own capture policy.
        let searchable = match item {
            ScriptNetworkOutputItem::SubresourceNetworkRecord(_) => true,
            ScriptNetworkOutputItem::SubresourceBodyFinished(end) => {
                !end.data_was_streamed()
                    && matches!(
                        end.result(),
                        moli_page_types::SubresourceBodyFinishedResult::Ready(_)
                    )
            }
            _ => return None,
        };
        let slot = item.observation_response_body_mut()?;
        // A visible prefix may keep a larger allocation or disk file alive.
        let charge = slot.retained_size_bytes();
        if !slot.is_captured() || charge == 0 {
            return None;
        }
        let mut state = store.lock();
        let id = state.next_id;
        state.next_id = id.checked_add(1).expect("pending response id overflow");
        let marker = SubresourceResponseBody::uncaptured(slot.len());
        let page = searchable && charge <= state.page_sources.limits().max_entry_bytes;
        if page {
            let entry = PageSource {
                body: Arc::new(slot.clone()),
                pending_marker: Some(marker.clone()),
            };
            state.page_sources.insert(id, entry, charge);
        }
        let body = std::mem::replace(slot, marker);
        let network = matches!(
            state.bodies.insert(id, body, charge),
            InsertOutcome::Stored { .. }
        );
        drop(state);
        (network || page).then(|| {
            PendingBody(Arc::new(Lease {
                id,
                store: store.clone(),
                page,
                network,
            }))
        })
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
    /// Commit the Page view at the same boundary as the Network observation.
    /// Eviction or disabling Page while the task was queued wins.
    pub(crate) fn publish_page_source(&self) {
        if self.0.page
            && let Some(entry) = self.0.store.lock().page_sources.get_mut(&self.0.id)
            && let Some(marker) = entry.pending_marker.take()
        {
            marker.publish_page_resource(&entry.body);
        }
    }

    pub(crate) fn restore(self, item: &mut ScriptNetworkOutputItem) {
        if !self.0.network {
            return;
        }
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
    page: bool,
    network: bool,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.store.lock();
        if self.network {
            state.bodies.remove(&self.id);
        }
        if self.page
            && state
                .page_sources
                .get(&self.id)
                .is_some_and(|entry| entry.pending_marker.is_some())
        {
            state.page_sources.remove(&self.id);
        }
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

    fn resource(bytes: &[u8]) -> ScriptNetworkOutputItem {
        ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(SubresourceBodyFinished::ready(
            SubresourceNetworkRequestHandle::new(1),
            SubresourceResponseBody::from_bytes(bytes.to_vec()),
        )))
    }

    #[test]
    fn page_resource_sources_are_bounded_and_do_not_enable_network_capture() {
        let subscription = NetworkEventSubscription::default();
        subscription.set_page_resource_budget(5);
        assert!(subscription.needs_response_body(3));
        assert!(!subscription.needs_response_body(6));
        assert_eq!(subscription.response_body_limit(), 0);
        let mut first = resource(b"old");
        let first_event = subscription.stage_response_body(&mut first).unwrap();
        let old = first.observation_response_body_mut().unwrap();
        assert!(!old.is_captured());
        assert_eq!(old.retained_size_bytes(), 0);
        assert!(old.materialize_bytes().is_err());
        assert!(old.materialize_page_resource().is_err());
        first_event.publish_page_source();
        drop(first_event);
        assert_eq!(old.materialize_page_resource().unwrap(), b"old");

        let mut streamed = response(b"xyz");
        assert!(subscription.stage_response_body(&mut streamed).is_none());
        let streaming_body = streamed.observation_response_body_mut().unwrap();
        assert!(streaming_body.materialize_page_resource().is_err());

        // A short prefix still pins the full allocation.
        let mut large = resource(b"abcdef");
        let body = large.observation_response_body_mut().unwrap();
        *body = body.prefix(2);
        assert!(subscription.stage_response_body(&mut large).is_none());
        assert!(
            large
                .observation_response_body_mut()
                .unwrap()
                .materialize_page_resource()
                .is_err()
        );
        assert_eq!(old.materialize_page_resource().unwrap(), b"old");

        let mut next = resource(b"new");
        subscription
            .stage_response_body(&mut next)
            .unwrap()
            .publish_page_source();
        let new = next.observation_response_body_mut().unwrap();
        assert!(old.materialize_page_resource().is_err());
        assert_eq!(new.materialize_page_resource().unwrap(), b"new");
        subscription.set_page_resource_budget(0);
        assert!(new.materialize_page_resource().is_err());
        assert!(!subscription.needs_response_body(1));
    }

    #[test]
    fn page_resource_sources_survive_network_delivery_and_respect_network_eviction() {
        let subscription = NetworkEventSubscription::default();
        subscription.set_inspector_capture_limits(3, 3);
        subscription.set_page_resource_budget(6);
        let mut first = resource(b"one");
        let first_event = subscription.stage_response_body(&mut first).unwrap();
        let mut second = resource(b"two");
        let second_event = subscription.stage_response_body(&mut second).unwrap();
        first_event.publish_page_source();
        second_event.publish_page_source();

        let mut delivered = first.clone();
        first_event.restore(&mut delivered);
        assert!(
            !delivered
                .observation_response_body_mut()
                .unwrap()
                .is_captured()
        );
        let mut delivered = second.clone();
        second_event.restore(&mut delivered);
        assert_eq!(
            delivered
                .observation_response_body_mut()
                .unwrap()
                .materialize_bytes()
                .unwrap(),
            b"two"
        );
        for (mut item, expected) in [(first, b"one"), (second, b"two")] {
            let body = item.observation_response_body_mut().unwrap();
            assert!(body.materialize_bytes().is_err());
            assert_eq!(body.materialize_page_resource().unwrap(), expected);
        }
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
