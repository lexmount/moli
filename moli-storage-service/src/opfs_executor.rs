use crate::{StorageServiceDispatchError, StorageServiceTaskError, quota::BucketOrder};
use moli_opfs::Opfs;
use moli_sqlite::{Database, RuntimeError, RuntimeHandle};
use parking_lot::Mutex;
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Maintenance {
    started: OnceLock<()>,
    done: CancellationToken,
    reap: Arc<tokio::sync::Notify>,
}

impl Drop for Maintenance {
    fn drop(&mut self) {
        self.done.cancel();
    }
}

/// One FIFO turn may install a file and switch its catalog reference. Both
/// operations run on the partition's blocking pool without waiting for a
/// second executor. Admission and quota waits stay outside this sequence.
#[derive(Clone)]
pub(super) struct OpfsExecutor {
    queue: Database<RuntimeError, Opfs>,
    runtime: RuntimeHandle,
    maintenance: Arc<Maintenance>,
    pub(super) admission: BucketOrder,
}

impl std::fmt::Debug for OpfsExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpfsExecutor").finish_non_exhaustive()
    }
}

impl OpfsExecutor {
    pub(super) fn new(backend: Opfs, runtime: RuntimeHandle) -> Self {
        Self {
            queue: Database::from_state(runtime.clone(), backend),
            runtime,
            maintenance: Default::default(),
            admission: Default::default(),
        }
    }

    fn start_maintenance(&self) {
        let maintenance = &self.maintenance;
        maintenance.started.get_or_init(|| {
            let done = maintenance.done.clone();
            let reap = maintenance.reap.clone();
            let queue = self.queue.clone();
            let _ = self.runtime.spawn(async move {
                let age = Duration::from_secs(30);
                let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + age, age);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = done.cancelled() => break,
                        _ = reap.notified() => {
                            match queue.execute(|opfs| Ok(opfs.reap_batch())).await {
                                Ok(true) => reap.notify_one(),
                                Ok(false) => {}
                                Err(_) => break,
                            }
                        }
                        _ = tick.tick() => {
                            let sweep = queue.execute(move |opfs| {
                                opfs.release_idle(age);
                                Ok(())
                            });
                            if sweep.await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn with_fixture<T>(&self, operation: impl FnOnce(&Opfs) -> T) -> T {
        assert!(!self.is_worker_thread());
        let (ready, entered) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel::<()>();
        self.dispatch(
            move |backend| {
                let _ = ready.send(backend.clone());
                let _ = resume.recv();
            },
            |_| {},
        )
        .unwrap();
        let backend = entered.recv().unwrap();
        let result = operation(&backend);
        drop(release);
        result
    }

    pub(super) fn dispatch<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Opfs) -> T + Send + 'static,
        completion: impl FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    ) -> Result<(), StorageServiceDispatchError> {
        self.submit(operation, completion, false)
    }

    pub(super) fn dispatch_or_complete<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Opfs) -> T + Send + 'static,
        completion: impl FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
    ) {
        let _ = self.submit(operation, completion, true);
    }

    fn submit<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Opfs) -> T + Send + 'static,
        completion: impl FnOnce(Result<T, StorageServiceTaskError>) + Send + 'static,
        report_rejection: bool,
    ) -> Result<(), StorageServiceDispatchError> {
        self.start_maintenance();
        let maintenance = self.maintenance.clone();
        let reply = Arc::new(Mutex::new(Some(completion)));
        let execute = reply.clone();
        let fallback = reply.clone();
        let submitted = self.queue.submit(
            None,
            move |opfs| {
                let value = operation(opfs);
                if opfs.needs_reap() {
                    maintenance.reap.notify_one()
                }
                let finish = execute.lock().take().expect("single OPFS completion");
                finish(Ok(value));
                Ok(())
            },
            move |result| {
                if let Err(error) = result
                    && let Some(finish) = fallback.lock().take()
                {
                    finish(Err(StorageServiceTaskError::Dispatch(error.to_string())));
                }
            },
        );
        if let Err(error) = submitted {
            if report_rejection {
                let finish = reply.lock().take().expect("unaccepted OPFS completion");
                finish(Err(StorageServiceTaskError::Dispatch(error.to_string())));
            }
            return Err(StorageServiceDispatchError::QueueClosed);
        }
        Ok(())
    }

    pub(super) fn drain(&self) -> Result<(), StorageServiceDispatchError> {
        if self.is_worker_thread() {
            return Err(StorageServiceDispatchError::ReentrantDrain);
        }
        self.queue
            .drain()
            .map_err(|_| StorageServiceDispatchError::QueueClosed)
    }

    pub(super) fn retire(&self) -> Result<(), StorageServiceDispatchError> {
        if self.is_worker_thread() {
            return Err(StorageServiceDispatchError::ReentrantDrain);
        }
        self.maintenance.done.cancel();
        self.queue
            .close_state(|opfs| {
                opfs.shutdown();
                Ok(())
            })
            .map_err(|_| StorageServiceDispatchError::QueueClosed)
    }

    pub(super) fn is_worker_thread(&self) -> bool {
        self.runtime.is_current()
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

        let executor = fixture();
        executor.retire().unwrap();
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

    fn fixture() -> OpfsExecutor {
        OpfsExecutor::new(Opfs::in_memory(), crate::buckets::test_runtime())
    }
    #[test]
    fn drain_waits_for_the_accepted_operation_and_its_completion() {
        let queue = fixture();
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (completion, completed) = mpsc::channel();
        queue
            .dispatch(
                move |_| {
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
    fn retirement_seals_unused_queues_and_joins_accepted_work() {
        let cold = fixture();
        cold.retire().unwrap();

        assert!(matches!(
            cold.dispatch(|_| (), |_| {}),
            Err(StorageServiceDispatchError::QueueClosed)
        ));

        let queue = fixture();
        let retained = queue.clone();
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (done, completed) = mpsc::channel();
        let nested = queue.clone();
        queue
            .dispatch(
                move |_| {
                    entered.send(()).unwrap();
                    receive(&resume);
                    assert!(matches!(
                        nested.retire(),
                        Err(StorageServiceDispatchError::ReentrantDrain)
                    ));
                },
                move |result| done.send(result).unwrap(),
            )
            .unwrap();
        receive(&waiting);
        let join = thread::spawn(move || queue.retire());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while retained.dispatch(|_| (), |_| {}).is_ok() {
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(!join.is_finished());
        assert!(matches!(
            retained.dispatch(|_| (), |_| {}),
            Err(StorageServiceDispatchError::QueueClosed)
        ));
        release.send(()).unwrap();
        join.join().unwrap().unwrap();
        completed.try_recv().unwrap().unwrap();
        retained.retire().unwrap();
    }

    #[test]
    fn drain_rejects_a_worker_waiting_for_itself() {
        let queue = fixture();
        let nested = queue.clone();
        let (sender, receiver) = mpsc::channel();
        queue
            .dispatch(
                move |_| nested.drain(),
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
