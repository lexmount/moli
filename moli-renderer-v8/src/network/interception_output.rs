use std::{collections::VecDeque, sync::Arc};

use parking_lot::Mutex;

use crate::{
    page_task_queue::RendererResourceCompletionSender,
    runtime::{PendingRendererOutputRecord, RendererOwnerAction, RendererTurnOutputJournal},
};

mod worker;
pub(crate) use worker::WorkerInterceptionOutput;
pub use worker::{ResourceInterceptionEvent, ResourceInterceptionPolicy};

#[derive(Clone, Debug)]
pub(crate) enum ResourceInterceptionContext {
    Document {
        source_document: crate::runtime::RendererDocumentLifecycleIdentity,
        output: InterceptionOutput,
    },
    Worker(Arc<WorkerInterceptionOutput>),
}

/// Native network facts normally join the Document's networking task source.
/// During a synchronous wait only, their already-resolved output may cross the
/// protocol transport directly. This capability has no PageVm or JS handles.
#[derive(Clone, Debug)]
pub(crate) struct InterceptionOutput {
    inner: Arc<InterceptionOutputInner>,
}

#[derive(Debug)]
struct InterceptionOutputInner {
    journal: RendererTurnOutputJournal,
    observers: super::NetworkEventSubscription,
    completion: Box<dyn InterceptionOutputTaskQueue>,
    state: Mutex<InterceptionOutputState>,
    closed_notify: tokio::sync::Notify,
}

/// Keep the request-side handle independent of concrete Page task payloads.
/// Documents can retain the output port without exposing their entire task
/// queue's recursive Send/Sync graph through every request client.
trait InterceptionOutputTaskQueue: std::fmt::Debug + Send + Sync {
    fn send(&self, wake: InterceptionOutputWake) -> bool;
}

impl InterceptionOutputTaskQueue for RendererResourceCompletionSender {
    fn send(&self, wake: InterceptionOutputWake) -> bool {
        self.send_resource_output(wake).is_ok()
    }
}

#[derive(Debug, Default)]
struct InterceptionOutputState {
    closed: bool,
    synchronous_wait: bool,
    wake_pending: bool,
    pending: VecDeque<PendingRendererOutputRecord>,
}

/// The queue must not keep a retired Document's output port alive.
#[derive(Debug)]
pub(crate) struct InterceptionOutputWake(std::sync::Weak<InterceptionOutputInner>);

impl InterceptionOutputWake {
    pub(crate) fn deliver(self) {
        if let Some(inner) = self.0.upgrade() {
            InterceptionOutput { inner }.drain();
        }
    }
}

pub(crate) struct SynchronousNetworkOutputScope(InterceptionOutput);

impl Drop for SynchronousNetworkOutputScope {
    fn drop(&mut self) {
        self.0.inner.state.lock().synchronous_wait = false;
    }
}

impl InterceptionOutput {
    pub(crate) fn new(
        journal: RendererTurnOutputJournal,
        completion: RendererResourceCompletionSender,
        observers: super::NetworkEventSubscription,
    ) -> Self {
        Self {
            inner: Arc::new(InterceptionOutputInner {
                journal,
                observers,
                completion: Box::new(completion),
                state: Mutex::new(InterceptionOutputState::default()),
                closed_notify: tokio::sync::Notify::new(),
            }),
        }
    }

    pub(crate) fn publish(&self, action: RendererOwnerAction) -> bool {
        self.publish_records([PendingRendererOutputRecord::owner_action(None, action)])
    }

    pub(crate) fn publish_network(
        &self,
        source_document: crate::runtime::RendererDocumentLifecycleIdentity,
        mut item: moli_page_types::ScriptNetworkOutputItem,
    ) -> bool {
        self.publish_records([self.network_record(source_document, &mut item)])
    }

    pub(super) fn network_record(
        &self,
        source_document: crate::runtime::RendererDocumentLifecycleIdentity,
        item: &mut moli_page_types::ScriptNetworkOutputItem,
    ) -> PendingRendererOutputRecord {
        PendingRendererOutputRecord::network(None, source_document, item, &self.inner.observers)
    }

    pub(super) fn publish_records(
        &self,
        records: impl IntoIterator<Item = PendingRendererOutputRecord>,
    ) -> bool {
        let mut state = self.inner.state.lock();
        if state.closed {
            return false;
        }
        if state.synchronous_wait {
            self.inner.journal.append_records(records);
            self.inner.journal.publish_pending();
            return true;
        }
        state.pending.extend(records);
        if state.wake_pending {
            return true;
        }
        state.wake_pending = true;
        if !self
            .inner
            .completion
            .send(InterceptionOutputWake(Arc::downgrade(&self.inner)))
        {
            state.pending.clear();
            state.wake_pending = false;
            return false;
        }
        true
    }

    /// Retirement drops undelivered pause capabilities, waking their network
    /// waiters even if this Document's networking tasks will no longer run.
    pub(crate) fn close(&self) {
        let mut state = self.inner.state.lock();
        if state.closed {
            return;
        }
        state.closed = true;
        // Close runs on the Document owner lane. Its resources have already
        // retired, so preserve their terminal facts before dropping pause
        // capabilities and the last networking-task wake. The enclosing owner
        // turn still resolves and publishes the journal's complete prefix.
        self.inner
            .journal
            .append_records(state.pending.drain(..).filter(|record| {
                matches!(
                    record.item(),
                    crate::runtime::RendererOutputItem::Observation(
                        crate::runtime::RendererProtocolObservation::Network { .. }
                    )
                )
            }));
        self.inner.closed_notify.notify_waiters();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.inner.state.lock().closed
    }

    pub(crate) async fn shutdown(&self) {
        loop {
            let notified = self.inner.closed_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_closed() {
                return;
            }
            notified.await;
        }
    }

    /// The parser can run DOMContentLoaded before the next networking task.
    /// Preserve FIFO through the last completed load for this Document. Leave
    /// later records and the existing wake for the networking task to handle.
    pub(crate) fn append_completed_network_prefix(
        &self,
        document: crate::runtime::RendererDocumentLifecycleIdentity,
    ) {
        let mut state = self.inner.state.lock();
        let last = state.pending.iter().rposition(|record| {
            matches!(
                record.item(),
                crate::runtime::RendererOutputItem::Observation(
                    crate::runtime::RendererProtocolObservation::Network {
                        source_document,
                        item: moli_page_types::ScriptNetworkOutputItem::SubresourceBodyFinished(_),
                    }
                ) if *source_document == document
            )
        });
        if let Some(last) = last {
            self.inner
                .journal
                .append_records(state.pending.drain(..=last));
        }
    }

    /// Called on the selected networking task, after earlier Page output.
    pub(crate) fn drain(&self) {
        let mut state = self.inner.state.lock();
        self.inner.journal.append_records(state.pending.drain(..));
        state.wake_pending = false;
    }

    /// The caller has published its command/related-context prefix. Future
    /// network facts can now publish while this Page's JS stack is suspended.
    pub(crate) fn enter_synchronous_wait(&self) -> SynchronousNetworkOutputScope {
        let mut state = self.inner.state.lock();
        assert!(
            !state.synchronous_wait,
            "synchronous network waits cannot overlap on one Page"
        );
        state.synchronous_wait = true;
        self.inner.journal.append_records(state.pending.drain(..));
        self.inner.journal.publish_pending();
        SynchronousNetworkOutputScope(self.clone())
    }
}
