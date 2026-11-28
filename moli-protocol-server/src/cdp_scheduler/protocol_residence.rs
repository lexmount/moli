use std::collections::{HashMap, VecDeque};

use moli_core::{RendererOutputCursor, RendererOutputStreamIdentity};
use moli_protocol::{
    ProtocolSchedulerWork, ProtocolSchedulerWorkKind, ProtocolWorkPublishSequence,
};

use super::ProtocolOutputSequence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProtocolSchedulerStep {
    Wait,
    CompleteReadyResidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkQueue {
    BrowserOutput,
    OwnerAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadyProtocolTurn {
    RendererOutput(RendererOutputCursor),
    Work(WorkQueue, ProtocolWorkPublishSequence),
}

#[derive(Debug)]
pub(super) struct RendererOutputPublicationWork {
    /// Exact concrete stream position whose records produced this batch.
    ///
    /// Stream-local sequencing and explicit cross-stream predecessors are the
    /// only renderer ordering authority. There is no process-global
    /// publication sequence and no source-shaped wake fallback.
    pub(super) renderer_output_cursor: RendererOutputCursor,
    /// Materialized protocol events, initially empty while the original
    /// projection is pending. Releasing them never rescans the renderer.
    pub(super) output: ProtocolOutputSequence,
    projection_pending: bool,
    delivery_predecessor: Option<RendererOutputCursor>,
    predecessors: Vec<moli_core::RendererOutputFence>,
}

#[derive(Debug)]
pub(super) struct SchedulerQueues {
    renderer_outputs: VecDeque<RendererOutputPublicationWork>,
    browser_output: VecDeque<ProtocolSchedulerWork>,
    owner_actions: VecDeque<ProtocolSchedulerWork>,
    next_protocol_work_publish_sequence: u64,
    pub(super) next_lane: usize,
    undelivered_renderer_outputs:
        HashMap<RendererOutputStreamIdentity, VecDeque<RendererOutputCursor>>,
}

impl Default for SchedulerQueues {
    fn default() -> Self {
        Self {
            renderer_outputs: VecDeque::new(),
            browser_output: VecDeque::new(),
            owner_actions: VecDeque::new(),
            next_protocol_work_publish_sequence: 1,
            next_lane: 0,
            undelivered_renderer_outputs: HashMap::new(),
        }
    }
}

impl SchedulerQueues {
    pub(super) fn protocol_residence_len(&self) -> usize {
        self.renderer_outputs.len() + self.browser_output.len() + self.owner_actions.len()
    }

    pub(super) fn work_queue(&self, queue: WorkQueue) -> &VecDeque<ProtocolSchedulerWork> {
        match queue {
            WorkQueue::OwnerAction => &self.owner_actions,
            WorkQueue::BrowserOutput => &self.browser_output,
        }
    }

    pub(super) fn take_work(
        &mut self,
        queue: WorkQueue,
        sequence: ProtocolWorkPublishSequence,
    ) -> ProtocolSchedulerWork {
        let queue = match queue {
            WorkQueue::OwnerAction => &mut self.owner_actions,
            WorkQueue::BrowserOutput => &mut self.browser_output,
        };
        let index = queue
            .binary_search_by_key(&sequence.get(), |work| work.publish_sequence().get())
            .expect("selected work remains queued");
        queue.remove(index).expect("selected work exists")
    }

    #[cfg(test)]
    pub(super) fn enqueue_renderer_output_publication(
        &mut self,
        cursor: RendererOutputCursor,
        output: ProtocolOutputSequence,
    ) {
        self.enqueue_pending_renderer_output_projection(cursor);
        assert!(self.complete_renderer_output_projection(cursor, output));
    }

    pub(super) fn enqueue_pending_renderer_output_projection(
        &mut self,
        cursor: RendererOutputCursor,
    ) {
        if self.renderer_output(cursor).is_some() {
            return;
        }
        let fifo = self
            .undelivered_renderer_outputs
            .entry(cursor.stream())
            .or_default();
        let index = fifo.partition_point(|pending| pending.sequence() < cursor.sequence());
        fifo.insert(index, cursor);
        let position = self
            .renderer_outputs
            .iter()
            .position(|work| {
                work.renderer_output_cursor.stream() == cursor.stream()
                    && work.renderer_output_cursor.sequence() > cursor.sequence()
            })
            .unwrap_or(self.renderer_outputs.len());
        self.renderer_outputs.insert(
            position,
            RendererOutputPublicationWork {
                renderer_output_cursor: cursor,
                output: ProtocolOutputSequence::empty(),
                projection_pending: true,
                delivery_predecessor: None,
                predecessors: Vec::new(),
            },
        );
    }

    pub(super) fn complete_renderer_output_projection(
        &mut self,
        cursor: RendererOutputCursor,
        output: ProtocolOutputSequence,
    ) -> bool {
        let Some(work) = self
            .renderer_output_mut(cursor)
            .filter(|work| work.projection_pending)
        else {
            return false;
        };
        work.projection_pending = false;
        let mut output = output;
        output.append(std::mem::replace(
            &mut work.output,
            ProtocolOutputSequence::empty(),
        ));
        work.output = output;
        true
    }

    pub(super) fn append_renderer_output_projection(
        &mut self,
        cursor: RendererOutputCursor,
        output: ProtocolOutputSequence,
    ) -> Result<(), ProtocolOutputSequence> {
        let Some(work) = self.renderer_output_mut(cursor) else {
            return Err(output);
        };
        work.output.append(output);
        Ok(())
    }

    pub(super) fn renderer_output(
        &self,
        cursor: RendererOutputCursor,
    ) -> Option<&RendererOutputPublicationWork> {
        self.renderer_outputs
            .iter()
            .find(|work| work.renderer_output_cursor == cursor)
    }

    fn renderer_output_mut(
        &mut self,
        cursor: RendererOutputCursor,
    ) -> Option<&mut RendererOutputPublicationWork> {
        self.renderer_outputs
            .iter_mut()
            .find(|work| work.renderer_output_cursor == cursor)
    }

    pub(super) fn next_renderer_output(
        &self,
        state: &moli_protocol::ProtocolWorkflowState<'_>,
    ) -> Option<RendererOutputCursor> {
        self.renderer_outputs
            .iter()
            .find(|work| self.renderer_output_is_ready(work, state))
            .map(|work| work.renderer_output_cursor)
    }

    pub(super) fn take_renderer_output(
        &mut self,
        cursor: RendererOutputCursor,
    ) -> RendererOutputPublicationWork {
        let index = self
            .renderer_outputs
            .iter()
            .position(|work| work.renderer_output_cursor == cursor)
            .expect("selected publication remains queued");
        let work = self.renderer_outputs.remove(index).unwrap();
        self.finish_renderer_output_delivery(cursor);
        work
    }

    pub(super) fn renderer_stream_head(
        &self,
        stream: RendererOutputStreamIdentity,
    ) -> Option<RendererOutputCursor> {
        self.undelivered_renderer_outputs
            .get(&stream)?
            .front()
            .copied()
    }

    fn waits_for_renderer_delivery(&self, work: &RendererOutputPublicationWork) -> bool {
        self.renderer_stream_head(work.renderer_output_cursor.stream())
            != Some(work.renderer_output_cursor)
            || self.delivery_predecessor_is_pending(work.delivery_predecessor)
    }

    pub(super) fn bind_renderer_delivery_predecessor(
        &mut self,
        cursor: RendererOutputCursor,
        predecessor: Option<RendererOutputCursor>,
    ) {
        let pending = self
            .renderer_output(cursor)
            .and_then(|work| work.delivery_predecessor)
            .filter(|earlier| self.delivery_predecessor_is_pending(Some(*earlier)));
        if let Some(work) = self.renderer_output_mut(cursor) {
            work.delivery_predecessor = pending.or(predecessor);
        }
    }

    pub(super) fn finish_renderer_output_delivery(&mut self, cursor: RendererOutputCursor) {
        let pending = self
            .undelivered_renderer_outputs
            .get_mut(&cursor.stream())
            .expect("delivered publication has a stream FIFO");
        assert_eq!(
            pending.pop_front(),
            Some(cursor),
            "only the stream head can be delivered"
        );
        if pending.is_empty() {
            self.undelivered_renderer_outputs.remove(&cursor.stream());
        }
    }

    fn delivery_predecessor_is_pending(&self, predecessor: Option<RendererOutputCursor>) -> bool {
        predecessor.is_some_and(|cursor| {
            self.undelivered_renderer_outputs
                .get(&cursor.stream())
                .is_some_and(|pending| {
                    pending
                        .binary_search_by_key(&cursor.sequence(), |cursor| cursor.sequence())
                        .is_ok()
                })
        })
    }

    pub(super) fn work_source_is_pending(&self, work: &ProtocolSchedulerWork) -> bool {
        self.delivery_predecessor_is_pending(work.renderer_delivery_predecessor())
            || work
                .renderer_output_source()
                .and_then(|cursor| self.renderer_output(cursor))
                .is_some_and(|source| source.projection_pending)
    }

    pub(super) fn renderer_output_is_ready(
        &self,
        work: &RendererOutputPublicationWork,
        state: &moli_protocol::ProtocolWorkflowState<'_>,
    ) -> bool {
        !work.projection_pending
            && !self.waits_for_renderer_delivery(work)
            && work
                .predecessors
                .iter()
                .all(|fence| state.renderer_output_cursor_is_projected(fence.cursor()))
    }

    pub(super) fn admit_protocol_work_publish_sequence(
        &mut self,
        publish_sequence: moli_protocol::ProtocolWorkPublishSequence,
    ) {
        assert_eq!(
            publish_sequence.get(),
            self.next_protocol_work_publish_sequence,
            "protocol work must be admitted in exact publication order"
        );
        self.next_protocol_work_publish_sequence = self
            .next_protocol_work_publish_sequence
            .checked_add(1)
            .expect("scheduler protocol work publish sequence exhausted");
    }

    pub(super) fn enqueue_protocol_work(&mut self, work: ProtocolSchedulerWork) {
        self.admit_protocol_work_publish_sequence(work.publish_sequence());
        // A projection may materialize events behind an independent Native
        // fence. Keep those events and their full predecessors on the original
        // publication, so its delivery receipt cannot precede its creation fact.
        let work = if let Some(source) = work.renderer_output_source()
            && self.renderer_output(source).is_some()
            && work.renderer_delivery_predecessor().is_none()
        {
            match work.into_renderer_fenced_output() {
                Ok(output) => {
                    let predecessors = output.predecessors;
                    let events = output.events;
                    let publication = self
                        .renderer_output_mut(source)
                        .expect("source publication retains its output");
                    let output = ProtocolOutputSequence::from_background_events(events);
                    publication.output.append(output);
                    publication.predecessors.extend(
                        predecessors
                            .into_iter()
                            .filter(|fence| fence.cursor() != source),
                    );
                    return;
                }
                Err(work) => *work,
            }
        } else {
            work
        };
        if work.kind() == ProtocolSchedulerWorkKind::ProtocolObservation {
            self.browser_output.push_back(work);
        } else {
            self.owner_actions.push_back(work);
        }
    }
}
