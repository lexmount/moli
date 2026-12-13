use std::sync::Arc;

use super::{BucketLease, StorageBucketRegistryHandle, storage_bucket_quota_owner};
use crate::{
    Opfs, OpfsError, OpfsResult, StorageBucketLocator, StorageServiceDispatchError,
    StorageServiceTaskError,
    quota::{Admission, BucketTurn},
};

enum FileAdmission {
    Access(Admission),
    Commit(Admission<Admission>),
}

impl FileAdmission {
    async fn acquire(
        self,
    ) -> Result<(Option<BucketTurn>, BucketTurn), StorageServiceDispatchError> {
        let (quota, file) = match self {
            Self::Access(file) => (None, file),
            Self::Commit(receipt) => {
                let (quota, file) = receipt.acquire().await?;
                (Some(quota), file)
            }
        };
        let (turn, ()) = file.acquire().await?;
        Ok((quota, turn))
    }
}

fn missing_bucket() -> OpfsError {
    OpfsError::NotFound("The storage bucket that owns this handle no longer exists.".to_owned())
}

impl StorageBucketRegistryHandle {
    /// File commands share the same ordered backend for Promise and synchronous callers.
    pub fn dispatch_opfs<T: Send + 'static>(
        self: &Arc<Self>,
        locator: StorageBucketLocator,
        operation: impl FnOnce(&Opfs) -> OpfsResult<T> + Send + 'static,
        completion: impl FnOnce(Result<OpfsResult<T>, StorageServiceTaskError>) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        self.submit_opfs(locator, false, move |opfs, _| operation(opfs), completion)
    }

    /// Take a fresh aggregate quota snapshot before issuing the filesystem turn.
    pub fn dispatch_opfs_quota_commit<T: Send + 'static>(
        self: &Arc<Self>,
        locator: StorageBucketLocator,
        operation: impl FnOnce(&Opfs, u64) -> OpfsResult<T> + Send + 'static,
        completion: impl FnOnce(Result<OpfsResult<T>, StorageServiceTaskError>) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        self.submit_opfs(locator, true, operation, completion)
    }

    fn submit_opfs<T: Send + 'static>(
        self: &Arc<Self>,
        locator: StorageBucketLocator,
        mutation: bool,
        operation: impl FnOnce(&Opfs, u64) -> OpfsResult<T> + Send + 'static,
        completion: impl FnOnce(Result<OpfsResult<T>, StorageServiceTaskError>) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        let token = self.service.admit()?;
        let finish = move |result| {
            let _token = token;
            completion(result);
        };
        let service = self.service.clone();
        let target = locator.clone();
        let run = move |opfs: &Opfs, limit| {
            // A deletion or expiry can invalidate a handle after preparation.
            if !service.opfs_bucket_is_active(&target) {
                return Err(missing_bucket());
            }
            operation(opfs, limit)
        };
        let order = &self.service.opfs.admission;
        let admission = if mutation {
            // Quota contention must leave OPFS available for snapshots and
            // writer cancellation. Book file order as soon as quota passes to
            // this operation, before yielding to the runtime.
            let order = order.clone();
            FileAdmission::Commit(
                self.service
                    .quota_coordinator
                    .enter_with(&locator, move |bucket| order.enter(bucket)),
            )
        } else {
            let turn = order.enter(&locator);
            if matches!(turn, Admission::Granted(..)) {
                let lease = self.service.bucket_lease(&locator);
                if lease.is_some() || matches!(locator, StorageBucketLocator::Default { .. }) {
                    return self.service.dispatch_opfs(
                        move |opfs| {
                            let _lease = lease;
                            run(opfs, 0)
                        },
                        finish,
                    );
                }
            }
            FileAdmission::Access(turn)
        };

        let store = self.clone();
        self.spawn(async move {
            let (quota, _turn) = match admission.acquire().await {
                Ok(guards) => guards,
                Err(error) => {
                    return finish(Err(StorageServiceTaskError::Dispatch(error.to_string())));
                }
            };
            let limit = store.prepare_opfs(&locator, mutation).await;
            store.service.opfs.dispatch_or_complete(
                move |opfs| {
                    let _quota = quota;
                    let (limit, _lease) = limit?;
                    run(opfs, limit)
                },
                finish,
            );
        })
    }

    async fn prepare_opfs(
        self: &Arc<Self>,
        locator: &StorageBucketLocator,
        mutation: bool,
    ) -> OpfsResult<(u64, Option<Arc<BucketLease>>)> {
        let mut lease = self.service.bucket_lease(locator);
        if lease.is_none() && matches!(locator, StorageBucketLocator::Named { .. }) {
            let target = locator.clone();
            lease = self
                .database
                .execute(move |registry| registry.activate_opfs_bucket(&target))
                .await
                .map_err(|_| OpfsError::InvalidState)?;
            if lease.is_none() {
                return Err(missing_bucket());
            }
        }
        let limit = if mutation {
            storage_bucket_quota_owner(self, locator)
                .ok_or_else(missing_bucket)?
                .max_opfs_usage()
                .await
                .map_err(|_| OpfsError::InvalidState)?
        } else {
            0
        };
        Ok((limit, lease))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    #[test]
    fn shutdown_waits_for_opfs_quota_and_delivery_after_sealing_admission() {
        let store = crate::new_test_storage_bucket_store(None);
        let bucket = StorageBucketLocator::default_bucket("closing");
        let quota = store.service.reserve_quota_commit(&bucket);
        let timeout = Duration::from_secs(5);
        let (sent, received) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        store
            .dispatch_opfs_quota_commit(
                bucket.clone(),
                |_, limit| Ok(limit),
                move |result| {
                    sent.send(result).unwrap();
                    let _ = resume.recv_timeout(timeout);
                },
            )
            .unwrap();

        let owner = store.clone();
        let drained = std::thread::spawn(move || owner.drain_before_indexed_db_shutdown());
        let deadline = Instant::now() + timeout;
        while !store.service.coordination.is_closed() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(matches!(
            store.dispatch_opfs(bucket, |_| Ok(()), |_| {}),
            Err(StorageServiceDispatchError::QueueClosed)
        ));
        assert!(!drained.is_finished());
        drop(quota);
        assert!(received.recv_timeout(timeout).unwrap().unwrap().unwrap() > 0);
        assert!(!drained.is_finished());
        release.send(()).unwrap();
        drained.join().unwrap().unwrap();
    }

    #[test]
    fn quota_handoff_orders_a_write_before_the_next_read_even_before_poll() {
        let runtime = moli_sqlite::Runtime::new().unwrap();
        let mut store = crate::new_test_storage_bucket_store(None);
        Arc::get_mut(&mut store).unwrap().runtime = runtime.handle();
        let bucket = StorageBucketLocator::default_bucket("grant");
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        store
            .spawn(async move {
                entered.send(()).unwrap();
                let _ = resume.recv_timeout(Duration::from_secs(10));
            })
            .unwrap();
        let timeout = Duration::from_secs(3);
        waiting.recv_timeout(timeout).unwrap();

        let quota = store.service.reserve_quota_commit(&bucket);
        let (send, received) = mpsc::channel();
        let written = send.clone();
        store
            .dispatch_opfs_quota_commit(
                bucket.clone(),
                |_, _| Ok("write"),
                move |result| written.send(result.unwrap().unwrap()).unwrap(),
            )
            .unwrap();
        drop(quota);
        store
            .dispatch_opfs(
                bucket,
                |_| Ok("read"),
                move |result| send.send(result.unwrap().unwrap()).unwrap(),
            )
            .unwrap();
        // Keep the coordinator stopped until the file thread has run a separate
        // bucket. It must see neither operation from the granted bucket yet.
        let (other, progress) = mpsc::channel();
        store
            .dispatch_opfs(
                StorageBucketLocator::default_bucket("other"),
                |_| Ok(()),
                move |result| other.send(result).unwrap(),
            )
            .unwrap();
        progress.recv_timeout(timeout).unwrap().unwrap().unwrap();
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release.send(()).unwrap();
        assert_eq!(received.recv_timeout(timeout).unwrap(), "write");
        assert_eq!(received.recv_timeout(timeout).unwrap(), "read");
    }
}
