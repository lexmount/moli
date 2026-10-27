//! Terminal state for one Page across all its Document replacements.
//! The owner checks it when taking and returning Page work. Only a stuck
//! owner needs a V8 interrupt, and only the isolate thread can check which
//! Page is entered when that interrupt arrives.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::Mutex;

use super::RendererDevToolsTarget;
use crate::v8_execution_watchdog::{TERMINATION_RETRY_DELAY, V8WatchdogDeadline, V8WatchdogTask};

// Moli's budget for finishing the current task on a shared isolate. A Page
// that reaches the owner earlier is retired immediately, without a V8 stop.
const PAGE_CLOSE_GRACE: Duration = Duration::from_millis(500);

enum CloseProgress {
    Requested,
    Waiting { _deadline: V8WatchdogDeadline },
    InterruptPending,
    Finished,
}

#[derive(Default)]
pub(super) struct PageClose {
    // Once published, a close cannot be revoked. Normal turns don't lock.
    progress: OnceLock<Mutex<CloseProgress>>,
    // The active Document can block the owner outside V8. Keep a single
    // cancellation endpoint across replacements, never a V8 or host handle.
    cancel_document_waits: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl PageClose {
    pub(super) fn requested(&self) -> bool {
        self.progress.get().is_some()
    }

    pub(super) fn bind_document_waits(&self, cancel: impl FnOnce() + Send + 'static) {
        let mut waits = self.cancel_document_waits.lock();
        if self.requested() {
            drop(waits);
            cancel();
        } else {
            *waits = Some(Box::new(cancel));
        }
    }

    fn cancel_waits(&self) {
        let cancel = self.cancel_document_waits.lock().take();
        if let Some(cancel) = cancel {
            cancel();
        }
    }

    pub(super) fn request(&self, target: &Arc<RendererDevToolsTarget>, immediate: bool) -> bool {
        let progress = self
            .progress
            .get_or_init(|| Mutex::new(CloseProgress::Requested));
        self.cancel_waits();
        let mut state = progress.lock();
        match *state {
            CloseProgress::Finished => false,
            CloseProgress::InterruptPending => true,
            _ if immediate => Self::post_interrupt(target, &mut state),
            CloseProgress::Waiting { .. } => true,
            CloseProgress::Requested => {
                *state = Self::wait(target, PAGE_CLOSE_GRACE);
                true
            }
        }
    }

    fn wait(target: &Arc<RendererDevToolsTarget>, delay: Duration) -> CloseProgress {
        CloseProgress::Waiting {
            _deadline: V8WatchdogDeadline::schedule(delay, target.clone()),
        }
    }

    fn post_interrupt(target: &RendererDevToolsTarget, state: &mut CloseProgress) -> bool {
        if target.io.post_close_interrupt() {
            *state = CloseProgress::InterruptPending;
            true
        } else {
            *state = CloseProgress::Finished;
            false
        }
    }

    /// Rearm only after delivery, so a suspended isolate cannot accumulate
    /// requests. A peer context or a native catch may consume this attempt.
    pub(super) fn claim_interrupt(&self, target: &Arc<RendererDevToolsTarget>) -> bool {
        let Some(progress) = self.progress.get() else {
            return false;
        };
        let mut state = progress.lock();
        if !matches!(*state, CloseProgress::InterruptPending) {
            return false;
        }
        *state = Self::wait(target, TERMINATION_RETRY_DELAY);
        true
    }

    pub(super) fn finish(&self) {
        // Drop any outstanding deadline and invalidate an interrupt already
        // posted to V8, including when teardown races the first request.
        *self
            .progress
            .get_or_init(|| Mutex::new(CloseProgress::Finished))
            .lock() = CloseProgress::Finished;
        self.cancel_waits();
    }
}

impl V8WatchdogTask for RendererDevToolsTarget {
    fn fire(self: Arc<Self>, _: crate::v8_execution_watchdog::V8ExecutionWatchdogRegistrationKey) {
        let close = self
            .page_close
            .as_ref()
            .expect("only Pages schedule a close");
        let mut state = close.progress.get().expect("scheduled Page close").lock();
        if matches!(*state, CloseProgress::Waiting { .. }) {
            PageClose::post_interrupt(&self, &mut state);
        }
    }
}
