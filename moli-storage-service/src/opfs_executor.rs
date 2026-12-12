use std::{collections::BTreeSet, fmt, sync::Arc};

use moli_opfs::Opfs;
use parking_lot::{Condvar, Mutex};

use crate::{StorageServiceDispatchError, StorageServiceTaskError, io_queue::StorageIoQueue};

/// One partition's OPFS backend and execution order. Ticket ownership never
/// leaves this module, including when a queued quota reservation is granted.
#[derive(Clone, Debug)]
pub(super) struct OpfsExecutor {
    backend: Opfs,
    queue: StorageIoQueue,
    sequence: OpfsSequence,
}

impl OpfsExecutor {
    pub(super) fn new(backend: Opfs) -> Self {
        Self {
            backend,
            queue: StorageIoQueue::default(),
            sequence: OpfsSequence::default(),
        }
    }

    /// Join the shared order and execute on this calling thread. Closures and
    /// their results may borrow caller-local, non-Send state.
    pub(super) fn run_sync<T>(&self, operation: impl FnOnce(&Opfs) -> T) -> T {
        self.sequence.run(|| operation(&self.backend))
    }

    /// Reserve a turn and enqueue it atomically, then run on the IO worker.
    /// Reserving before admission could strand that worker behind a ticket
    /// whose job was enqueued later by a concurrent submitter.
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
        self.queue
            .dispatch_prepared(|| self.prepare(operation), completion)
    }

    pub(super) fn dispatch_or_complete<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Opfs) -> T + Send + 'static,
        completion: impl FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    ) {
        self.queue
            .dispatch_prepared_or_complete(|| self.prepare(operation), completion);
    }

    fn prepare<T, F: FnOnce(&Opfs) -> T + Send + 'static>(
        &self,
        operation: F,
    ) -> impl FnOnce() -> T + Send + 'static + use<T, F> {
        let backend = self.backend.clone();
        let reservation = self.sequence.reserve();
        move || {
            let _turn = reservation.enter();
            operation(&backend)
        }
    }

    pub(super) fn drain(&self) -> Result<(), StorageServiceDispatchError> {
        self.queue.drain()
    }

    pub(super) fn is_worker_thread(&self) -> bool {
        self.queue.is_worker_thread()
    }
}

#[derive(Clone, Default)]
struct OpfsSequence {
    inner: Arc<OpfsSequenceInner>,
}

#[derive(Default)]
struct OpfsSequenceInner {
    state: Mutex<OpfsSequenceState>,
    ready: Condvar,
}

#[derive(Default)]
struct OpfsSequenceState {
    next_ticket: u64,
    serving: u64,
    cancelled: BTreeSet<u64>,
}

struct OpfsReservation {
    inner: Arc<OpfsSequenceInner>,
    ticket: Option<u64>,
}

struct OpfsTurn {
    inner: Arc<OpfsSequenceInner>,
    ticket: u64,
}

impl fmt::Debug for OpfsSequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.inner.state.lock();
        f.debug_struct("OpfsSequence")
            .field("next_ticket", &state.next_ticket)
            .field("serving", &state.serving)
            .field("cancelled", &state.cancelled.len())
            .finish()
    }
}

impl OpfsSequence {
    fn reserve(&self) -> OpfsReservation {
        let mut state = self.inner.state.lock();
        let ticket = state.next_ticket;
        state.next_ticket = state
            .next_ticket
            .checked_add(1)
            .expect("storage IO ticket space exhausted");
        OpfsReservation {
            inner: self.inner.clone(),
            ticket: Some(ticket),
        }
    }

    fn run<T>(&self, operation: impl FnOnce() -> T) -> T {
        let _turn = self.reserve().enter();
        operation()
    }
}

impl OpfsReservation {
    fn enter(mut self) -> OpfsTurn {
        let ticket = self.ticket.take().expect("storage IO ticket already used");
        let mut state = self.inner.state.lock();
        while state.serving != ticket {
            self.inner.ready.wait(&mut state);
        }
        drop(state);
        OpfsTurn {
            inner: self.inner.clone(),
            ticket,
        }
    }
}

impl Drop for OpfsReservation {
    fn drop(&mut self) {
        let Some(ticket) = self.ticket.take() else {
            return;
        };
        let mut state = self.inner.state.lock();
        state.cancelled.insert(ticket);
        advance_cancelled_tickets(&mut state);
        self.inner.ready.notify_all();
    }
}

impl Drop for OpfsTurn {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock();
        debug_assert_eq!(state.serving, self.ticket);
        state.serving = state
            .serving
            .checked_add(1)
            .expect("storage IO ticket space exhausted");
        advance_cancelled_tickets(&mut state);
        self.inner.ready.notify_all();
    }
}

fn advance_cancelled_tickets(state: &mut OpfsSequenceState) {
    while state.cancelled.remove(&state.serving) {
        state.serving = state
            .serving
            .checked_add(1)
            .expect("storage IO ticket space exhausted");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc, sync::mpsc, thread, time::Duration};

    fn receive<T>(receiver: &mpsc::Receiver<T>) -> T {
        receiver.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn run_sync_accepts_borrowed_non_send_state_on_the_caller_thread() {
        let executor = OpfsExecutor::new(Opfs::in_memory());
        let caller = thread::current().id();
        let local = Rc::new(Cell::new(false));
        let result = executor.run_sync(|_| {
            assert_eq!(thread::current().id(), caller);
            local.set(true);
            local.clone()
        });
        assert!(local.get());
        assert!(Rc::ptr_eq(&local, &result));
    }

    #[test]
    fn sequenced_submission_cannot_overtake_a_reserved_job_before_enqueue() {
        let executor = OpfsExecutor::new(Opfs::in_memory());
        let (reserved, reservation_ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (completed_tx, completed_rx) = mpsc::channel();
        let first = {
            let executor = executor.clone();
            let completed_tx = completed_tx.clone();
            thread::spawn(move || {
                executor
                    .queue
                    .dispatch_prepared(
                        || {
                            let reservation = executor.sequence.reserve();
                            reserved.send(()).unwrap();
                            receive(&resume);
                            move || {
                                let _turn = reservation.enter();
                                "first"
                            }
                        },
                        move |result| completed_tx.send(result).unwrap(),
                    )
                    .unwrap();
            })
        };
        receive(&reservation_ready);
        let (attempting_tx, attempting_rx) = mpsc::channel();
        let (submitted_tx, submitted_rx) = mpsc::channel();
        let second = {
            let executor = executor.clone();
            thread::spawn(move || {
                attempting_tx.send(()).unwrap();
                executor
                    .dispatch(
                        |_| "second",
                        move |result| completed_tx.send(result).unwrap(),
                    )
                    .unwrap();
                submitted_tx.send(()).unwrap();
            })
        };
        receive(&attempting_rx);
        let premature_submission = submitted_rx.recv_timeout(Duration::from_millis(100));
        release.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
        assert!(
            matches!(premature_submission, Err(mpsc::RecvTimeoutError::Timeout)),
            "a later job must not be queued ahead of an already reserved ticket"
        );
        assert_eq!(receive(&completed_rx).unwrap(), "first");
        assert_eq!(receive(&completed_rx).unwrap(), "second");
        executor.drain().unwrap();
    }

    #[test]
    fn rejected_sequenced_job_can_submit_cleanup_and_cancels_its_ticket() {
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
            executor.run_sync(|_| done.send(()).unwrap());
        });
        receive(&completed);
        submitter.join().unwrap();
    }
}
