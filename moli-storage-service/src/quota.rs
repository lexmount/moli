use std::{
    collections::{BTreeMap, VecDeque, btree_map::Entry},
    sync::Arc,
};

use parking_lot::Mutex;
use tokio::sync::oneshot;

use crate::{StorageBucketLocator, StorageServiceDispatchError};

type Grant = Box<dyn FnOnce(BucketTurn) -> Result<(), BucketTurn> + Send>;

/// A per-bucket turn is booked at submission, before polling its receipt.
/// Only contended turns allocate a channel.
#[derive(Clone, Default)]
pub(crate) struct BucketOrder {
    active: Arc<Mutex<BTreeMap<StorageBucketLocator, VecDeque<Grant>>>>,
}

impl std::fmt::Debug for BucketOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BucketOrder").finish_non_exhaustive()
    }
}

pub(crate) enum Admission<T = ()> {
    Granted(BucketTurn, T),
    Waiting(oneshot::Receiver<(BucketTurn, T)>),
}

impl<T> Admission<T> {
    pub(crate) async fn acquire(self) -> Result<(BucketTurn, T), StorageServiceDispatchError> {
        match self {
            Self::Granted(turn, extra) => Ok((turn, extra)),
            Self::Waiting(receipt) => receipt
                .await
                .map_err(|_| StorageServiceDispatchError::QueueClosed),
        }
    }
}

impl BucketOrder {
    pub(crate) fn enter(&self, locator: &StorageBucketLocator) -> Admission {
        self.enter_with(locator, |_| ())
    }

    /// Book a dependent turn at handoff, before waking the waiting task.
    /// No user code or IO runs here. Always release the first order's lock
    /// before touching the second order.
    pub(crate) fn enter_with<T: Send + 'static>(
        &self,
        locator: &StorageBucketLocator,
        book: impl FnOnce(&StorageBucketLocator) -> T + Send + 'static,
    ) -> Admission<T> {
        let mut active = self.active.lock();
        match active.entry(locator.clone()) {
            Entry::Vacant(slot) => {
                slot.insert(VecDeque::new());
                drop(active);
                let turn = BucketTurn {
                    order: self.clone(),
                    locator: Some(locator.clone()),
                };
                Admission::Granted(turn, book(locator))
            }
            Entry::Occupied(mut slot) => {
                let (send, receipt) = oneshot::channel();
                slot.get_mut().push_back(Box::new(move |turn| {
                    let extra = book(turn.locator());
                    send.send((turn, extra)).map_err(|(turn, _)| turn)
                }));
                Admission::Waiting(receipt)
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn try_reserve(&self, locator: &StorageBucketLocator) -> Option<BucketTurn> {
        match self.enter(locator) {
            Admission::Granted(turn, ()) => Some(turn),
            Admission::Waiting(_) => None,
        }
    }
}

/// Exclusive access to one bucket until the guard is dropped.
#[derive(Debug)]
pub struct BucketTurn {
    order: BucketOrder,
    locator: Option<StorageBucketLocator>,
}

impl BucketTurn {
    pub fn locator(&self) -> &StorageBucketLocator {
        self.locator.as_ref().expect("live bucket turn")
    }
}

impl Drop for BucketTurn {
    fn drop(&mut self) {
        let Some(mut locator) = self.locator.take() else {
            return;
        };
        loop {
            let next = {
                let mut active = self.order.active.lock();
                let waiters = active.get_mut(&locator).expect("active bucket turn");
                let Some(next) = waiters.pop_front() else {
                    active.remove(&locator);
                    return;
                };
                next
            };
            // Wake outside the lock. Take the turn back from a cancelled
            // receiver to skip arbitrarily long runs of abandoned requests.
            let Err(mut abandoned) = next(BucketTurn {
                order: self.order.clone(),
                locator: Some(locator),
            }) else {
                return;
            };
            locator = abandoned.locator.take().expect("undelivered bucket turn");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Admission, BucketOrder};
    use crate::{StorageBucketId, StorageBucketLocator};
    fn named_bucket(id: u64) -> StorageBucketLocator {
        StorageBucketLocator::named(
            "storage-key:v1;origin=https://quota.example",
            StorageBucketId::new(id).expect("test bucket ID should be non-zero"),
        )
    }

    #[test]
    fn async_quota_receipts_preserve_order_and_release_abandoned_grants() {
        let service = crate::StorageService::in_memory_for_test();
        let runtime = moli_sqlite::Runtime::new().unwrap();
        let bucket = named_bucket(1);
        let held = service.reserve_quota_commit(&bucket);
        let first = service.reserve_quota_commit_async(bucket.clone());
        // Abandoned waiters must drain iteratively even when every send fails.
        for _ in 0..1024 {
            drop(service.reserve_quota_commit_async(bucket.clone()));
        }
        let last = service.reserve_quota_commit_async(bucket.clone());
        let other = service.reserve_quota_commit_async(named_bucket(2));
        let independent = runtime.handle().wait(other).unwrap().unwrap();
        assert_eq!(independent.locator(), &named_bucket(2));
        drop(held);
        let granted = runtime.handle().wait(first).unwrap().unwrap();
        assert_eq!(granted.locator(), &bucket);
        assert!(service.quota_coordinator.try_reserve(&bucket).is_none());
        drop(granted);
        // The last waiter already holds a reservation but never polls.
        assert!(service.quota_coordinator.try_reserve(&bucket).is_none());
        drop(last);
        assert!(service.quota_coordinator.try_reserve(&bucket).is_some());
    }

    #[test]
    fn only_a_predecessor_in_the_same_bucket_can_delay_a_turn() {
        let order = BucketOrder::default();
        let bucket = named_bucket(1);
        let first = order.try_reserve(&bucket).unwrap();
        let Admission::Waiting(mut second) = order.enter(&bucket) else {
            panic!("second turn passed first")
        };
        let Admission::Waiting(mut third) = order.enter(&bucket) else {
            panic!("third turn passed first")
        };
        let other = order.try_reserve(&named_bucket(2)).unwrap();
        assert_eq!(other.locator(), &named_bucket(2));
        assert!(second.try_recv().is_err());
        drop(first);
        let second = second.try_recv().unwrap();
        assert!(third.try_recv().is_err());
        drop(second);
        drop(third.try_recv().unwrap());
        assert!(order.active.lock().get(&bucket).is_none());
    }
}
