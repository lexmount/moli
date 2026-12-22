use std::sync::Arc;

use parking_lot::Mutex;

use crate::{
    page_task_queue::RendererResourceCompletionSender,
    runtime::{
        PendingRendererOutputRecord, RendererOutputItem, RendererOwnerAction,
        RendererProtocolObservation, RendererTurnOutputJournal,
    },
    types::{AsyncSubresourceFetchEvent, ScriptNetworkOutputItem, SubresourceNetworkRequestHandle},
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
    fn send(&self, event: AsyncSubresourceFetchEvent) -> bool;
}

impl InterceptionOutputTaskQueue for RendererResourceCompletionSender {
    fn send(&self, event: AsyncSubresourceFetchEvent) -> bool {
        self.send_async_subresource_event(event).is_ok()
    }
}

#[derive(Debug, Default)]
struct InterceptionOutputState {
    closed: bool,
    synchronous_wait: bool,
    wake_pending: bool,
    pending: Vec<PendingRendererOutputRecord>,
}

/// A coalesced networking task drains native facts only. Erase its captured
/// publisher so a queued wake does not expose the journal/queue's recursive
/// implementation types through every resource-completion envelope.
pub(crate) struct InterceptionOutputWake(Box<dyn FnOnce() + Send>);

impl std::fmt::Debug for InterceptionOutputWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InterceptionOutputWake")
            .finish_non_exhaustive()
    }
}

impl InterceptionOutputWake {
    pub(crate) fn drain(self) {
        (self.0)();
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
        self.publish_record(PendingRendererOutputRecord::owner_action(None, action))
    }

    pub(crate) fn publish_network(
        &self,
        source_document: crate::runtime::RendererDocumentLifecycleIdentity,
        mut item: moli_page_types::ScriptNetworkOutputItem,
    ) -> bool {
        self.publish_record(self.network_record(source_document, &mut item))
    }

    pub(super) fn network_record(
        &self,
        source_document: crate::runtime::RendererDocumentLifecycleIdentity,
        item: &mut moli_page_types::ScriptNetworkOutputItem,
    ) -> PendingRendererOutputRecord {
        PendingRendererOutputRecord::network(None, source_document, item, &self.inner.observers)
    }

    pub(super) fn publish_record(&self, record: PendingRendererOutputRecord) -> bool {
        let mut state = self.inner.state.lock();
        if state.closed {
            return false;
        }
        if state.synchronous_wait {
            self.inner.journal.append(record);
            self.inner.journal.publish_pending();
            return true;
        }
        state.pending.push(record);
        if state.wake_pending {
            return true;
        }
        state.wake_pending = true;
        if !self
            .inner
            .completion
            .send(AsyncSubresourceFetchEvent::InterceptionOutputReady({
                let output = Arc::downgrade(&self.inner);
                InterceptionOutputWake(Box::new(move || {
                    if let Some(inner) = output.upgrade() {
                        InterceptionOutput { inner }.drain();
                    }
                }))
            }))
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

    /// Called on the selected networking task, after earlier Page output.
    pub(crate) fn drain(&self) {
        let mut state = self.inner.state.lock();
        self.inner.journal.append_records(state.pending.drain(..));
        state.wake_pending = false;
    }

    /// Appends the pending observations for the request whose result the owner
    /// is applying. The Networking wake still owns all other queued records.
    pub(crate) fn append_request_observations(&self, handle: SubresourceNetworkRequestHandle) {
        let mut state = self.inner.state.lock();
        let mut records = state.pending.extract_if(.., |record| {
            matches!(
                record.item(),
                RendererOutputItem::Observation(RendererProtocolObservation::Network { item, .. })
                    if network_request_handle(item) == Some(handle)
            )
        });
        if let Some(first) = records.next() {
            self.inner
                .journal
                .append_records(std::iter::once(first).chain(records));
        }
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

fn network_request_handle(
    item: &ScriptNetworkOutputItem,
) -> Option<SubresourceNetworkRequestHandle> {
    match item {
        ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => record.request_handle(),
        ScriptNetworkOutputItem::SubresourceRequestStarted(request)
        | ScriptNetworkOutputItem::SubresourceRequestUpdated(request) => Some(request.handle()),
        ScriptNetworkOutputItem::SubresourceRequestExtraInfo { handle, .. } => Some(*handle),
        ScriptNetworkOutputItem::SubresourceResponseStarted(response) => Some(response.handle()),
        ScriptNetworkOutputItem::SubresourceBodyFinished(body) => Some(body.handle()),
        ScriptNetworkOutputItem::SubresourceDataReceived(data) => Some(data.handle()),
        ScriptNetworkOutputItem::SubresourceEventSourceMessageReceived(message) => {
            Some(message.handle())
        }
        ScriptNetworkOutputItem::WebSocketNetworkEvent(_)
        | ScriptNetworkOutputItem::WebSocketLifecycleEvent(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_task_queue::RendererResourceCompletionTestHarness;
    use crate::runtime::{
        PageId, RendererDocumentLifecycleIdentity, RendererDocumentToken, RendererFrameToken,
        RendererLifecycleEpoch, RendererOutputStreamIdentity,
    };
    use crate::types::{
        PendingSubresourceContinueEvent, SubresourceBodyFinished, SubresourceDataReceived,
    };

    #[test]
    fn parser_script_request_observations_leave_other_records_for_networking() {
        let page_id = PageId::new_for_testing(1);
        let document = RendererDocumentLifecycleIdentity {
            frame: RendererFrameToken::root(page_id),
            document: RendererDocumentToken::new_for_testing(page_id, 1),
            epoch: RendererLifecycleEpoch(1),
        };
        let mut tasks = RendererResourceCompletionTestHarness::new();
        let journal = RendererTurnOutputJournal::new(
            RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
        );
        let output = InterceptionOutput::new(journal.clone(), tasks.sender());
        let script = SubresourceNetworkRequestHandle::new(1);
        let other = SubresourceNetworkRequestHandle::new(2);
        let data = |handle| {
            ScriptNetworkOutputItem::SubresourceDataReceived(SubresourceDataReceived::new(
                handle, 1, 1,
            ))
        };
        let finished = |handle| {
            ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
                SubresourceBodyFinished::failed(handle, "test terminal".to_owned()),
            ))
        };
        let observation = |item| {
            RendererOutputItem::Observation(RendererProtocolObservation::Network {
                source_document: document,
                item,
            })
        };
        let control = PendingSubresourceContinueEvent::Completed { internal_id: 7 };
        let worker = ResourceInterceptionContext::worker(
            Some(ResourceInterceptionContext::Document {
                source_document: document,
                output: output.clone(),
            }),
            |_| unreachable!("worker control must use the parent Document route"),
        );

        assert!(output.publish_network(document, data(other)));
        assert!(output.publish_network(document, data(script)));
        assert!(worker.publish_continue(control.clone(), None));
        assert!(output.publish_network(document, finished(script)));

        output.append_request_observations(script);
        let script_output = journal.settle().expect("script source output");
        assert!(
            script_output
                .records()
                .iter()
                .map(|record| record.item())
                .eq([observation(data(script)), observation(finished(script))].iter())
        );
        output.append_request_observations(script);
        assert!(journal.settle().is_none());
        assert!(output.publish_network(document, finished(other)));

        let Some(AsyncSubresourceFetchEvent::InterceptionOutputReady(wake)) =
            tasks.pop_next_async_subresource_event()
        else {
            panic!("the existing Networking wake must still be queued");
        };
        wake.drain();
        let networking_output = journal.settle().expect("remaining Networking output");
        let worker_control =
            RendererOutputItem::OwnerAction(RendererOwnerAction::SubresourceContinue {
                response_body: None,
                network_pause: None,
                source_document: document,
                event: Box::new(control),
            });
        assert!(
            networking_output
                .records()
                .iter()
                .map(|record| record.item())
                .eq([
                    observation(data(other)),
                    worker_control,
                    observation(finished(other))
                ]
                .iter())
        );
        assert!(!tasks.has_ready_completion());
    }
}
