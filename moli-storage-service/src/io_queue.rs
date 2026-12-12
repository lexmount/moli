use std::{
    error::Error,
    fmt,
    sync::{Arc, mpsc},
    thread,
};

use parking_lot::{Condvar, Mutex};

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

/// Failure reported through a storage operation's completion callback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageServiceTaskError {
    /// A deferred quota waiter could not enqueue its now-ready operation.
    Dispatch(String),
}

impl fmt::Display for StorageServiceTaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dispatch(error) => f.write_str(error),
        }
    }
}

impl Error for StorageServiceTaskError {}

#[derive(Clone, Default)]
pub(crate) struct StorageIoQueue {
    state: Arc<Mutex<StorageIoQueueState>>,
    idle: Arc<Condvar>,
}

#[derive(Default)]
struct StorageIoQueueState {
    sender: Option<mpsc::Sender<StorageIoJob>>,
    worker: Option<thread::ThreadId>,
    queued: usize,
    forwarded: usize,
}

/// Keeps an asynchronous handoff visible to drain, including its completion.
pub(crate) struct Forwarded(StorageIoQueue);

impl Drop for Forwarded {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.forwarded -= 1;
        if state.forwarded == 0 {
            self.0.idle.notify_all();
        }
    }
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
            let mut state = self.state.lock();
            if state.worker == Some(thread::current().id()) {
                return Err(StorageServiceDispatchError::ReentrantDrain);
            }
            // A cold SQL operation can itself enqueue recovery here. Take the
            // queue barrier only after that producer has finished.
            while state.forwarded != 0 {
                self.idle.wait(&mut state);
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

    /// Settle deferred work through completion even if enqueueing fails.
    pub(crate) fn dispatch_or_complete<T, Operation, Completion>(
        &self,
        operation: Operation,
        completion: Completion,
    ) where
        T: Send + 'static,
        Operation: FnOnce() -> T + Send + 'static,
        Completion: FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    {
        self.dispatch_prepared_or_complete(|| operation, completion);
    }

    pub(super) fn dispatch_prepared_or_complete<T, Operation, Completion>(
        &self,
        prepare: impl FnOnce() -> Operation,
        completion: Completion,
    ) where
        T: Send + 'static,
        Operation: FnOnce() -> T + Send + 'static,
        Completion: FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    {
        let completion = Arc::new(Mutex::new(Some(completion)));
        let enqueued = completion.clone();
        if let Err(error) = self.dispatch_prepared(prepare, move |result| {
            let complete = enqueued.lock().take().expect("storage completion");
            complete(result);
        }) {
            let complete = completion
                .lock()
                .take()
                .expect("rejected storage completion");
            complete(Err(StorageServiceTaskError::Dispatch(error.to_string())));
        }
    }

    /// Submit directly to another FIFO unless earlier coordination (e.g. a
    /// bucket deletion) still needs to run. The IO worker never waits for the
    /// forwarded result.
    pub(crate) fn forward(
        &self,
        submit: impl FnOnce(Forwarded) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        let mut state = self.state.lock();
        state.forwarded += 1;
        let queued = state.queued != 0;
        drop(state);
        let ticket = Forwarded(self.clone());
        if queued {
            self.dispatch(move || submit(ticket), |_| {})
        } else {
            submit(ticket);
            Ok(())
        }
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
        let mut submission = self.state.lock();
        let operation = prepare();
        submission.queued += 1;
        let state = self.state.clone();
        let result = sender.send(Box::new(move || {
            completion(Ok(operation()));
            state.lock().queued -= 1;
        }));
        if result.is_err() {
            submission.queued -= 1;
        }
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

fn run_storage_io_queue(receiver: mpsc::Receiver<StorageIoJob>) {
    while let Ok(job) = receiver.recv() {
        job();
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
    fn drain_rejects_a_worker_waiting_for_itself() {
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
        queue.drain().unwrap();
    }
}
