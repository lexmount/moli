use moli_opfs::Opfs;

use crate::{
    StorageServiceDispatchError, StorageServiceTaskError, io_queue::StorageIoQueue,
    quota::BucketOrder,
};

/// The FIFO owns all filesystem execution. A bucket turn covers only
/// preparation before submission, never the wait for quota or file IO.
#[derive(Clone, Debug)]
pub(super) struct OpfsExecutor {
    backend: Opfs,
    queue: StorageIoQueue,
    pub(super) admission: BucketOrder,
}

impl OpfsExecutor {
    pub(super) fn new(backend: Opfs) -> Self {
        Self {
            backend,
            queue: StorageIoQueue::default(),
            admission: BucketOrder::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn with_fixture<T>(&self, operation: impl FnOnce(&Opfs) -> T) -> T {
        assert!(!self.is_worker_thread());
        let (ready, entered) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel::<()>();
        self.dispatch(
            move |_| {
                let _ = ready.send(());
                let _ = resume.recv();
            },
            |_| {},
        )
        .unwrap();
        entered.recv().unwrap();
        let result = operation(&self.backend);
        drop(release);
        result
    }

    pub(super) fn dispatch<T, Operation, Completion>(
        &self,
        operation: Operation,
        completion: Completion,
    ) -> Result<(), StorageServiceDispatchError>
    where
        T: Send + 'static,
        Operation: FnOnce(&Opfs) -> T + Send + 'static,
        Completion: FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    {
        let backend = self.backend.clone();
        self.queue.dispatch(move || operation(&backend), completion)
    }

    pub(super) fn dispatch_or_complete<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Opfs) -> T + Send + 'static,
        completion: impl FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    ) {
        let backend = self.backend.clone();
        self.queue
            .dispatch_or_complete(move || operation(&backend), completion);
    }

    pub(super) fn drain(&self) -> Result<(), StorageServiceDispatchError> {
        self.queue.drain()
    }

    pub(super) fn retire(&self) -> Result<(), StorageServiceDispatchError> {
        self.queue.retire()
    }

    pub(super) fn is_worker_thread(&self) -> bool {
        self.queue.is_worker_thread()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    fn receive<T>(receiver: &mpsc::Receiver<T>) -> T {
        receiver.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn rejected_job_can_submit_cleanup() {
        struct Cleanup(OpfsExecutor);

        impl Drop for Cleanup {
            fn drop(&mut self) {
                assert!(matches!(
                    self.0.dispatch(|_| (), |_| {}),
                    Err(StorageServiceDispatchError::QueueClosed)
                ));
            }
        }

        let mut executor = OpfsExecutor::new(Opfs::in_memory());
        executor.queue = StorageIoQueue::closed_for_test();
        let (done, completed) = mpsc::channel();
        let submitter = thread::spawn(move || {
            let cleanup = Cleanup(executor.clone());
            assert!(matches!(
                executor.dispatch(move |_| drop(cleanup), |_| {}),
                Err(StorageServiceDispatchError::QueueClosed)
            ));
            done.send(()).unwrap();
        });
        receive(&completed);
        submitter.join().unwrap();
    }
}
