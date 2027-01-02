use std::{pin::pin, sync::Arc, time::Duration};

use parking_lot::Mutex;
use tokio::sync::Notify;

use super::*;
use crate::context_bootstrap::owner_promise::OwnerPromiseSink as WebCryptoCompletionSink;

/// The abandoned long jobs in the whole process from which on new ones wait.
///
/// A running job cannot be stopped, so it outlives an owner that closes. The
/// limit of the owner's blocking threads no longer counts it then, and owners
/// that start long jobs and close again would pile up threads. Jobs of open
/// owners do not count, so that busy pages do not hold up others.
pub(super) const MAX_ABANDONED_LONG_JOBS: usize = 16;

/// How soon a waiting job sees that its owner has closed. It holds only its
/// input until then.
const OWNER_CHECK_INTERVAL: Duration = Duration::from_millis(250);

static RUNNING_LONG_JOBS: Mutex<Vec<Arc<WebCryptoCompletionSink>>> = Mutex::new(Vec::new());
static LONG_JOB_ENDED: Notify = Notify::const_new();

struct RunningLongJob(Arc<WebCryptoCompletionSink>);

impl RunningLongJob {
    /// Returns `None` if the owner has closed since the job was requested.
    fn start(completion_tx: &Arc<WebCryptoCompletionSink>) -> Option<Self> {
        let mut running = RUNNING_LONG_JOBS.lock();
        if !completion_tx.has_open_owner() {
            return None;
        }

        running.push(completion_tx.clone());
        Some(Self(completion_tx.clone()))
    }
}

impl Drop for RunningLongJob {
    fn drop(&mut self) {
        RUNNING_LONG_JOBS
            .lock()
            .retain(|job| !Arc::ptr_eq(job, &self.0));
        LONG_JOB_ENDED.notify_waiters();
    }
}

pub(super) fn spawn_long_job<F>(
    handle: tokio::runtime::Handle,
    completion_tx: WebCryptoCompletionSink,
    operation: F,
) where
    F: FnOnce() -> Result<WebCryptoTaskResult, WebCryptoRejection> + Send + 'static,
{
    if !has_too_many_abandoned_jobs() {
        handle.spawn_blocking(move || run_long_job(completion_tx, operation));
        return;
    }

    // The owner has few blocking threads, and its short jobs need them too. So
    // the job takes one only when it may run.
    handle.spawn(async move {
        if wait_for_abandoned_jobs(&completion_tx).await {
            tokio::task::spawn_blocking(move || run_long_job(completion_tx, operation));
        }
    });
}

fn has_too_many_abandoned_jobs() -> bool {
    RUNNING_LONG_JOBS
        .lock()
        .iter()
        .filter(|job| !job.has_open_owner())
        .count()
        >= MAX_ABANDONED_LONG_JOBS
}

/// Returns `false` if the owner closes before the job may run.
async fn wait_for_abandoned_jobs(completion_tx: &WebCryptoCompletionSink) -> bool {
    loop {
        // Created before the check, so that it also sees a job that ends between
        // the check and the wait.
        let mut job_ended = pin!(LONG_JOB_ENDED.notified());
        if !has_too_many_abandoned_jobs() {
            return true;
        }

        while tokio::time::timeout(OWNER_CHECK_INTERVAL, job_ended.as_mut())
            .await
            .is_err()
        {
            if !completion_tx.has_open_owner() {
                return false;
            }
        }
    }
}

fn run_long_job(
    completion_tx: WebCryptoCompletionSink,
    operation: impl FnOnce() -> Result<WebCryptoTaskResult, WebCryptoRejection>,
) {
    let completion_tx = Arc::new(completion_tx);
    let Some(running_job) = RunningLongJob::start(&completion_tx) else {
        return;
    };

    let result = operation();
    drop(running_job);

    // Only the running job shared the sink.
    if let Some(completion_tx) = Arc::into_inner(completion_tx) {
        completion_tx.send(result);
    }
}
