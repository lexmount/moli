use super::long_jobs::spawn_long_job;
use super::*;
use crate::context_bootstrap::owner_promise::OwnerPromiseSink as WebCryptoCompletionSink;

#[derive(Clone, Copy)]
pub(crate) enum WebCryptoJobLength {
    Short,
    /// The page chooses the amount of work, which can take minutes.
    Long,
}

pub(crate) fn register_webcrypto_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    promise: &PendingCryptoPromise<'s>,
) -> Option<(tokio::runtime::Handle, WebCryptoCompletionSink)> {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return None;
    };
    Some((
        handle,
        WebCryptoCompletionSink::register(scope, promise.resolver())?,
    ))
}

pub(crate) fn spawn_webcrypto_bytes_task<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    operation: F,
) where
    F: FnOnce() -> Result<Vec<u8>, WebCryptoError> + Send + 'static,
{
    // Callers must finish all JS-observable normalization before this point;
    // the blocking closure may only touch snapshotted bytes and enum params.
    spawn_webcrypto_result_task(handle, completion_tx, move || {
        operation()
            .map(WebCryptoTaskResult::Bytes)
            .map_err(WebCryptoRejection::from)
    });
}

pub(crate) fn spawn_webcrypto_key_task<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    operation: F,
) where
    F: FnOnce() -> Result<CryptoKeyClonePayload, WebCryptoRejection> + Send + 'static,
{
    // The task receives a clone payload rather than a V8 handle so all
    // primitive work and key-material import stay off the renderer callback.
    spawn_webcrypto_result_task(handle, completion_tx, move || {
        operation().map(|payload| WebCryptoTaskResult::CryptoKey(Box::new(payload)))
    });
}

pub(crate) fn spawn_webcrypto_key_pair_task<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    operation: F,
) where
    F: FnOnce() -> Result<(CryptoKeyClonePayload, CryptoKeyClonePayload), WebCryptoError>
        + Send
        + 'static,
{
    spawn_webcrypto_result_task(handle, completion_tx, move || {
        operation()
            .map(key_pair_task_result)
            .map_err(WebCryptoRejection::from)
    });
}

pub(crate) fn key_pair_task_result(
    (private_key, public_key): (CryptoKeyClonePayload, CryptoKeyClonePayload),
) -> WebCryptoTaskResult {
    WebCryptoTaskResult::CryptoKeyPair {
        private_key: Box::new(private_key),
        public_key: Box::new(public_key),
    }
}

pub(crate) fn spawn_webcrypto_bool_task<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    operation: F,
) where
    F: FnOnce() -> Result<bool, WebCryptoError> + Send + 'static,
{
    spawn_webcrypto_result_task(handle, completion_tx, move || {
        operation()
            .map(WebCryptoTaskResult::Bool)
            .map_err(WebCryptoRejection::from)
    });
}

pub(crate) fn spawn_webcrypto_result_task<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    operation: F,
) where
    F: FnOnce() -> Result<WebCryptoTaskResult, WebCryptoRejection> + Send + 'static,
{
    spawn_webcrypto_job(handle, completion_tx, WebCryptoJobLength::Short, operation);
}

pub(crate) fn spawn_webcrypto_job<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    length: WebCryptoJobLength,
    operation: F,
) where
    F: FnOnce() -> Result<WebCryptoTaskResult, WebCryptoRejection> + Send + 'static,
{
    if matches!(length, WebCryptoJobLength::Long) {
        spawn_long_job(handle, completion_tx, operation);
        return;
    }

    handle.spawn_blocking(move || {
        // A busy blocking thread still takes queued jobs after the runtime of a
        // closed page has shut down.
        if !completion_tx.has_open_owner() {
            return;
        }

        completion_tx.send(operation());
    });
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::super::long_jobs::MAX_ABANDONED_LONG_JOBS;
    use super::*;

    const DISPATCH_TIMEOUT: Duration = Duration::from_secs(5);
    const LONG_TASK_ID: u64 = 1;
    const SHORT_TASK_ID: u64 = 2;

    /// A long job that runs until its release is sent or dropped.
    ///
    /// The runtime comes last, because dropping it waits for the job.
    struct LongTestJob {
        release_tx: mpsc::Sender<()>,
        completion_tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerWebCryptoCompletion>,
        completion_rx:
            tokio::sync::mpsc::UnboundedReceiver<crate::worker::WorkerWebCryptoCompletion>,
        runtime: tokio::runtime::Runtime,
    }

    impl LongTestJob {
        fn spawn(started_tx: &mpsc::Sender<()>) -> Self {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .max_blocking_threads(1)
                .enable_time()
                .build()
                .expect("WebCrypto dispatch test runtime should build");
            let (completion_tx, completion_rx) = tokio::sync::mpsc::unbounded_channel();
            let (release_tx, release_rx) = mpsc::channel();
            let started_tx = started_tx.clone();
            spawn_webcrypto_job(
                runtime.handle().clone(),
                WebCryptoCompletionSink::Worker {
                    task_id: LONG_TASK_ID,
                    tx: completion_tx.clone(),
                },
                WebCryptoJobLength::Long,
                move || {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv();
                    Ok(WebCryptoTaskResult::Bytes(Vec::new()))
                },
            );

            Self {
                release_tx,
                completion_tx,
                completion_rx,
                runtime,
            }
        }

        fn next_completed_task_id(&mut self) -> u64 {
            let completion_rx = &mut self.completion_rx;
            self.runtime
                .block_on(async {
                    tokio::time::timeout(DISPATCH_TIMEOUT, completion_rx.recv()).await
                })
                .expect("a job should end in time")
                .expect("a job should deliver its result")
                .task_id
        }

        /// Closes the owner and waits until the job is gone.
        fn close(self) {
            let release_tx = self.release_tx;
            drop(self.completion_rx);
            self.runtime
                .block_on(async {
                    tokio::time::timeout(DISPATCH_TIMEOUT, async {
                        while release_tx.send(()).is_ok() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await
                })
                .expect("a waiting job should give up when its owner closes");
        }
    }

    /// Starts as many long jobs as may outlive their owners. Each one runs until
    /// its sender is dropped.
    fn abandon_long_jobs(
        started_tx: &mpsc::Sender<()>,
        started_rx: &mpsc::Receiver<()>,
    ) -> Vec<mpsc::Sender<()>> {
        (0..MAX_ABANDONED_LONG_JOBS)
            .map(|_| {
                let job = LongTestJob::spawn(started_tx);
                started_rx
                    .recv_timeout(DISPATCH_TIMEOUT)
                    .expect("a long job should start below the limit");
                drop(job.completion_rx);
                job.runtime.shutdown_background();
                job.release_tx
            })
            .collect()
    }

    #[test]
    fn waiting_long_jobs_leave_the_blocking_threads_to_short_ones() {
        let (started_tx, started_rx) = mpsc::channel();
        let mut abandoned_jobs = abandon_long_jobs(&started_tx, &started_rx);

        // The owner has a single blocking thread.
        let mut job = LongTestJob::spawn(&started_tx);
        spawn_webcrypto_bytes_task(
            job.runtime.handle().clone(),
            WebCryptoCompletionSink::Worker {
                task_id: SHORT_TASK_ID,
                tx: job.completion_tx.clone(),
            },
            || Ok(Vec::new()),
        );
        assert_eq!(job.next_completed_task_id(), SHORT_TASK_ID);
        assert_eq!(started_rx.try_recv(), Err(mpsc::TryRecvError::Empty));

        abandoned_jobs.pop();
        job.release_tx
            .send(())
            .expect("the long job should still wait");
        assert_eq!(job.next_completed_task_id(), LONG_TASK_ID);
        assert_eq!(started_rx.try_recv(), Ok(()));
    }

    #[test]
    fn waiting_long_jobs_do_not_start_after_their_owner_has_closed() {
        let (started_tx, started_rx) = mpsc::channel();
        let mut abandoned_jobs = abandon_long_jobs(&started_tx, &started_rx);

        LongTestJob::spawn(&started_tx).close();
        assert_eq!(started_rx.try_recv(), Err(mpsc::TryRecvError::Empty));

        // The job may run now, but nobody waits for its result.
        let job = LongTestJob::spawn(&started_tx);
        abandoned_jobs.clear();
        job.close();
        assert_eq!(started_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn long_jobs_of_open_owners_do_not_keep_further_long_jobs_waiting() {
        let (started_tx, started_rx) = mpsc::channel();
        let mut open_jobs = Vec::new();
        for _ in 0..=MAX_ABANDONED_LONG_JOBS {
            open_jobs.push(LongTestJob::spawn(&started_tx));
            started_rx
                .recv_timeout(DISPATCH_TIMEOUT)
                .expect("a long job should start next to those of open owners");
        }
    }

    #[test]
    fn webcrypto_task_does_not_start_after_its_owner_has_closed() {
        for length in [WebCryptoJobLength::Short, WebCryptoJobLength::Long] {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .max_blocking_threads(1)
                .build()
                .expect("WebCrypto dispatch test runtime should build");
            let (completion_tx, completion_rx) = tokio::sync::mpsc::unbounded_channel();
            let (started_tx, started_rx) = mpsc::channel();

            drop(completion_rx);
            spawn_webcrypto_job(
                runtime.handle().clone(),
                WebCryptoCompletionSink::Worker {
                    task_id: 1,
                    tx: completion_tx,
                },
                length,
                move || {
                    let _ = started_tx.send(());
                    Ok(WebCryptoTaskResult::Bytes(Vec::new()))
                },
            );

            // The only thread takes the jobs in order.
            runtime
                .block_on(runtime.handle().spawn_blocking(|| ()))
                .expect("the blocking thread should reach the next job");
            assert_eq!(started_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    }

    #[test]
    fn webcrypto_bytes_tasks_start_independently_on_the_blocking_pool() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(2)
            .enable_time()
            .build()
            .expect("WebCrypto dispatch test runtime should build");
        let handle = runtime.handle().clone();
        let (completion_tx, mut completion_rx) = tokio::sync::mpsc::unbounded_channel();
        let (started_tx, started_rx) = mpsc::channel();
        let mut release_txs = Vec::new();

        for (task_id, byte) in [(1_u64, 1_u8), (2, 2)] {
            let (release_tx, release_rx) = mpsc::channel();
            release_txs.push(release_tx);
            let started_tx = started_tx.clone();
            spawn_webcrypto_bytes_task(
                handle.clone(),
                WebCryptoCompletionSink::Worker {
                    task_id,
                    tx: completion_tx.clone(),
                },
                move || {
                    started_tx
                        .send(task_id)
                        .expect("dispatch test should still receive task starts");
                    release_rx
                        .recv()
                        .expect("dispatch test should release each blocking task");
                    Ok(vec![byte])
                },
            );
        }
        drop(started_tx);
        drop(completion_tx);

        // Hold both operations open and require both blocking closures to
        // start before either is allowed to finish. Unlike a wall-clock
        // speedup assertion, this observes independent dispatch directly and
        // remains valid on a single-CPU or heavily loaded runner.
        let mut started_task_ids = Vec::new();
        for _ in 0..2 {
            if let Ok(task_id) = started_rx.recv_timeout(DISPATCH_TIMEOUT) {
                started_task_ids.push(task_id);
            }
        }
        for release_tx in release_txs {
            release_tx
                .send(())
                .expect("blocking task should remain live until release");
        }
        started_task_ids.sort_unstable();
        assert_eq!(
            started_task_ids,
            vec![1, 2],
            "both WebCrypto operations must enter the blocking pool before either completes"
        );

        let mut completed_task_ids = runtime.block_on(async {
            tokio::time::timeout(DISPATCH_TIMEOUT, async {
                let first = completion_rx
                    .recv()
                    .await
                    .expect("first WebCrypto completion should arrive");
                let second = completion_rx
                    .recv()
                    .await
                    .expect("second WebCrypto completion should arrive");
                [first.task_id, second.task_id]
            })
            .await
            .expect("independently dispatched WebCrypto tasks should complete")
        });
        completed_task_ids.sort_unstable();
        assert_eq!(completed_task_ids, [1, 2]);
    }
}
