use std::{
    error::Error,
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, mpsc},
    thread,
};

use parking_lot::Mutex;

type StorageIoJob = Box<dyn FnOnce() + Send + 'static>;

/// Failure to enqueue work on the partition-owned storage IO sequence.
#[derive(Debug)]
pub enum StorageServiceDispatchError {
    /// The dedicated storage IO thread could not be created.
    WorkerSpawn(std::io::Error),
    /// The queue worker exited before accepting the task.
    QueueClosed,
    /// A worker cannot wait for a barrier queued behind its own operation.
    ReentrantDrain,
}

impl fmt::Display for StorageServiceDispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkerSpawn(error) => write!(f, "failed to start storage IO worker: {error}"),
            Self::QueueClosed => f.write_str("storage IO queue is closed"),
            Self::ReentrantDrain => f.write_str("storage IO worker cannot drain its own queue"),
        }
    }
}

impl Error for StorageServiceDispatchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::WorkerSpawn(error) => Some(error),
            Self::QueueClosed | Self::ReentrantDrain => None,
        }
    }
}

/// Failure produced while executing one accepted storage IO task.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageServiceTaskError {
    /// The operation panicked. The queue catches it so later tasks can still run.
    Panicked,
    /// A deferred quota waiter could not enqueue its now-ready operation.
    Dispatch(String),
}

impl fmt::Display for StorageServiceTaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Panicked => f.write_str("storage IO task panicked"),
            Self::Dispatch(error) => f.write_str(error),
        }
    }
}

impl Error for StorageServiceTaskError {}

#[derive(Clone, Default)]
pub(crate) struct StorageIoQueue {
    state: Arc<Mutex<StorageIoQueueState>>,
}

#[derive(Default)]
struct StorageIoQueueState {
    sender: Option<mpsc::Sender<StorageIoJob>>,
    worker: Option<thread::ThreadId>,
}

impl fmt::Debug for StorageIoQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let started = self.state.lock().sender.is_some();
        f.debug_struct("StorageIoQueue")
            .field("started", &started)
            .finish()
    }
}

impl StorageIoQueue {
    pub(crate) fn ensure_started(&self) -> Result<(), StorageServiceDispatchError> {
        self.sender().map(|_| ())
    }

    pub(crate) fn is_worker_thread(&self) -> bool {
        self.state.lock().worker == Some(thread::current().id())
    }

    /// The caller has stopped producers. Wait only on the partition owner,
    /// never on this queue's worker or a V8 event loop.
    pub(crate) fn drain(&self) -> Result<(), StorageServiceDispatchError> {
        let sender = {
            let state = self.state.lock();
            if state.worker == Some(thread::current().id()) {
                return Err(StorageServiceDispatchError::ReentrantDrain);
            }
            let Some(sender) = &state.sender else {
                return Ok(());
            };
            sender.clone()
        };
        let (done, completed) = mpsc::channel();
        sender
            .send(Box::new(move || {
                let _ = done.send(());
            }))
            .map_err(|_| StorageServiceDispatchError::QueueClosed)?;
        completed
            .recv()
            .map_err(|_| StorageServiceDispatchError::QueueClosed)
    }

    pub(crate) fn dispatch<T, Operation, Completion>(
        &self,
        operation: Operation,
        completion: Completion,
    ) -> Result<(), StorageServiceDispatchError>
    where
        T: Send + 'static,
        Operation: FnOnce() -> T + Send + 'static,
        Completion: FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    {
        self.dispatch_prepared(|| operation, completion)
    }

    /// Prepare a job and append it to the FIFO in one admission step.
    /// Captured cleanup runs outside the admission lock if enqueueing fails.
    pub(super) fn dispatch_prepared<T, Operation, Completion>(
        &self,
        prepare: impl FnOnce() -> Operation,
        completion: Completion,
    ) -> Result<(), StorageServiceDispatchError>
    where
        T: Send + 'static,
        Operation: FnOnce() -> T + Send + 'static,
        Completion: FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    {
        let sender = self.sender()?;
        let submission = self.state.lock();
        let result = sender.send(storage_io_job(prepare(), completion));
        // A rejected job can drop captures which submit cleanup to this queue.
        drop(submission);
        result.map_err(|_| StorageServiceDispatchError::QueueClosed)
    }

    #[cfg(test)]
    pub(super) fn closed_for_test() -> Self {
        let queue = Self::default();
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        queue.state.lock().sender = Some(sender);
        queue
    }

    fn sender(&self) -> Result<mpsc::Sender<StorageIoJob>, StorageServiceDispatchError> {
        let mut state = self.state.lock();
        if let Some(sender) = &state.sender {
            return Ok(sender.clone());
        }

        let (sender, receiver) = mpsc::channel::<StorageIoJob>();
        let worker = thread::Builder::new()
            .name("moli-storage-io".to_owned())
            .spawn(move || run_storage_io_queue(receiver))
            .map_err(StorageServiceDispatchError::WorkerSpawn)?;
        state.worker = Some(worker.thread().id());
        state.sender = Some(sender.clone());
        Ok(sender)
    }
}

fn storage_io_job<T, Operation, Completion>(
    operation: Operation,
    completion: Completion,
) -> StorageIoJob
where
    T: Send + 'static,
    Operation: FnOnce() -> T + Send + 'static,
    Completion: FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
{
    Box::new(move || {
        let result = catch_unwind(AssertUnwindSafe(operation))
            .map_err(|_| StorageServiceTaskError::Panicked);
        completion(result);
    })
}

fn run_storage_io_queue(receiver: mpsc::Receiver<StorageIoJob>) {
    while let Ok(job) = receiver.recv() {
        // An operation panic is normally converted to StorageServiceTaskError
        // inside `dispatch`. Catch completion callback panics as well so one
        // faulty client cannot terminate the partition's storage IO sequence.
        let _ = catch_unwind(AssertUnwindSafe(job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn receive<T>(receiver: &mpsc::Receiver<T>) -> T {
        receiver.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn draining_unused_queue_does_not_start_a_worker() {
        let queue = StorageIoQueue::default();
        queue.drain().unwrap();
        assert!(queue.state.lock().sender.is_none());
    }

    #[test]
    fn drain_waits_for_the_accepted_operation_and_its_completion() {
        let queue = StorageIoQueue::default();
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (completion, completed) = mpsc::channel();
        queue
            .dispatch(
                move || {
                    entered.send(()).unwrap();
                    receive(&resume);
                },
                move |result| {
                    result.unwrap();
                    completion.send(()).unwrap();
                },
            )
            .unwrap();
        receive(&waiting);
        let (done, drained) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = done.send(queue.drain());
        });
        assert!(matches!(drained.try_recv(), Err(mpsc::TryRecvError::Empty)));
        release.send(()).unwrap();
        receive(&drained).unwrap();
        receive(&completed);
        worker.join().unwrap();
    }

    #[test]
    fn drain_rejects_a_worker_waiting_for_itself_and_survives_panicked_work() {
        let queue = StorageIoQueue::default();
        let nested = queue.clone();
        let (sender, receiver) = mpsc::channel();
        queue
            .dispatch(
                move || nested.drain(),
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .unwrap();
        assert!(matches!(
            receive(&receiver).unwrap(),
            Err(StorageServiceDispatchError::ReentrantDrain)
        ));
        queue
            .dispatch(
                || panic!("accepted storage operation failed"),
                |result| {
                    assert_eq!(result, Err(StorageServiceTaskError::Panicked));
                },
            )
            .unwrap();
        queue.drain().unwrap();
    }
}
