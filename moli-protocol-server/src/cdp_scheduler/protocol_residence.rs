use std::collections::{HashMap, VecDeque};

use moli_core::{RendererOutputCursor, RendererOutputStreamIdentity};
use moli_protocol::{ProtocolNavigationDependency, ProtocolSchedulerWork};

use super::ProtocolOutputSequence;

/// The next scheduler-owned transition for concrete protocol residence.
///
/// This is deliberately not a generic source signal. Every renderer
/// publication has already been frozen before this decision is made, and
/// the queue contains only frozen output or an exact browser-owner action.
/// The adapter may wait, close a provisional load-binding window, or
/// complete one ready residence. Ordinary queueing provides non-reentrance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProtocolSchedulerStep {
    /// No concrete residence may advance in this adapter turn.
    Wait,
    /// The selected concrete residence is ready for its single completion.
    CompleteReadyResidence,
}

#[derive(Debug)]
/// One durable, concrete protocol-scheduler residence.
///
/// An admitted publication reserves its original cursor while its owned
/// workflow projects the frozen records outside the actor. Completion fills
/// that same position with concrete protocol events. Work produced during
/// projection inherits the original source and exact load predecessors. The
/// queue owns no renderer source capability or permission to rescan Page state.
pub(super) enum ProtocolSchedulerResidence {
    /// A frozen renderer-produced event batch with exact output and load
    /// prerequisites.
    RendererOutputPublication(RendererOutputPublicationWork),
    /// A concrete browser-owner action or protocol continuation.
    ///
    /// The payload already owns its exact route and lifetime identity.
    ProtocolWork { work: ProtocolSchedulerWork },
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

impl ProtocolSchedulerResidence {
    pub(super) fn waits_for_command_output(&self) -> bool {
        matches!(self, Self::ProtocolWork { work, .. }
            if work.is_waiting_for_command_output())
    }

    pub(super) fn navigation_dependency(&self) -> ProtocolNavigationDependency {
        match self {
            // These events were already authorized and projected from a
            // concrete renderer publication. Their exact load and output
            // prerequisites control delivery. A new NavigationRequest on the
            // same target must not also suspend the active document's output
            // until that unrelated response arrives.
            Self::RendererOutputPublication(_) => ProtocolNavigationDependency::Independent,
            Self::ProtocolWork { work, .. } => work.navigation_dependency(),
        }
    }
}

#[derive(Debug)]
pub(super) struct SchedulerQueues {
    /// Concrete output and independent owner work in admission order.
    pub(super) protocol_residences: VecDeque<ProtocolSchedulerResidence>,
    next_protocol_work_publish_sequence: u64,
    /// The head of each stream owns the next delivery opportunity.
    undelivered_renderer_outputs:
        HashMap<RendererOutputStreamIdentity, VecDeque<RendererOutputCursor>>,
}

impl Default for SchedulerQueues {
    fn default() -> Self {
        Self {
            protocol_residences: VecDeque::new(),
            next_protocol_work_publish_sequence: 1,
            undelivered_renderer_outputs: HashMap::new(),
        }
    }
}

impl SchedulerQueues {
    pub(super) fn protocol_residence_len(&self) -> usize {
        self.protocol_residences.len()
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
        if self.renderer_output_index(cursor).is_some() {
            return;
        }
        let fifo = self
            .undelivered_renderer_outputs
            .entry(cursor.stream())
            .or_default();
        let index = fifo.partition_point(|pending| pending.sequence() < cursor.sequence());
        fifo.insert(index, cursor);
        let position = self.protocol_residences.iter().position(|residence| matches!(residence,
            ProtocolSchedulerResidence::RendererOutputPublication(work)
                if work.renderer_output_cursor.stream() == cursor.stream() && work.renderer_output_cursor.sequence() > cursor.sequence()
        )).unwrap_or(self.protocol_residences.len());
        self.protocol_residences.insert(
            position,
            ProtocolSchedulerResidence::RendererOutputPublication(RendererOutputPublicationWork {
                renderer_output_cursor: cursor,
                output: ProtocolOutputSequence::empty(),
                projection_pending: true,
                delivery_predecessor: None,
                predecessors: Vec::new(),
            }),
        );
    }

    pub(super) fn complete_renderer_output_projection(
        &mut self,
        cursor: RendererOutputCursor,
        output: ProtocolOutputSequence,
    ) -> bool {
        let Some(work) =
            self.protocol_residences
                .iter_mut()
                .find_map(|residence| match residence {
                    ProtocolSchedulerResidence::RendererOutputPublication(work)
                        if work.renderer_output_cursor == cursor && work.projection_pending =>
                    {
                        Some(work)
                    }
                    _ => None,
                })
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
        let Some(work) =
            self.protocol_residences
                .iter_mut()
                .find_map(|residence| match residence {
                    ProtocolSchedulerResidence::RendererOutputPublication(work)
                        if work.renderer_output_cursor == cursor =>
                    {
                        Some(work)
                    }
                    _ => None,
                })
        else {
            return Err(output);
        };
        work.output.append(output);
        Ok(())
    }

    pub(super) fn renderer_output_index(&self, cursor: RendererOutputCursor) -> Option<usize> {
        self.protocol_residences.iter().position(|residence| matches!(residence,
            ProtocolSchedulerResidence::RendererOutputPublication(work) if work.renderer_output_cursor == cursor
        ))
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
        let undelivered = &self.undelivered_renderer_outputs;
        if let Some(work) =
            self.protocol_residences
                .iter_mut()
                .find_map(|residence| match residence {
                    ProtocolSchedulerResidence::RendererOutputPublication(work)
                        if work.renderer_output_cursor == cursor =>
                    {
                        Some(work)
                    }
                    _ => None,
                })
        {
            // Projection handoff retains the exact predecessor until delivery.
            work.delivery_predecessor = work
                .delivery_predecessor
                .filter(|earlier| {
                    undelivered.get(&earlier.stream()).is_some_and(|pending| {
                        pending
                            .binary_search_by_key(&earlier.sequence(), |cursor| cursor.sequence())
                            .is_ok()
                    })
                })
                .or(predecessor);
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

    pub(super) fn renderer_output_source_is_pending(
        &self,
        residence: &ProtocolSchedulerResidence,
    ) -> bool {
        match residence {
            ProtocolSchedulerResidence::RendererOutputPublication(work) =>
                work.projection_pending || self.waits_for_renderer_delivery(work),
            ProtocolSchedulerResidence::ProtocolWork { work } => {
                self.delivery_predecessor_is_pending(work.renderer_delivery_predecessor()) ||
                    work.renderer_output_source().and_then(|source| self.renderer_output_index(source))
                        .is_some_and(|index| matches!(&self.protocol_residences[index],
                            ProtocolSchedulerResidence::RendererOutputPublication(source) if source.projection_pending))
            }
        }
    }

    pub(super) fn residence_is_ready_to_complete(
        &self,
        residence: &ProtocolSchedulerResidence,
        conn: &moli_protocol::ProtocolWorkflowState<'_>,
    ) -> bool {
        self.residence_scheduler_step(residence, conn)
            == ProtocolSchedulerStep::CompleteReadyResidence
    }

    pub(super) fn residence_scheduler_step(
        &self,
        residence: &ProtocolSchedulerResidence,
        conn: &moli_protocol::ProtocolWorkflowState<'_>,
    ) -> ProtocolSchedulerStep {
        if residence.waits_for_command_output() || self.renderer_output_source_is_pending(residence)
        {
            return ProtocolSchedulerStep::Wait;
        }
        let projected = match residence {
            ProtocolSchedulerResidence::RendererOutputPublication(work) => work
                .predecessors
                .iter()
                .all(|fence| conn.renderer_output_cursor_is_projected(fence.cursor())),
            ProtocolSchedulerResidence::ProtocolWork { work } => {
                conn.protocol_work_predecessor_is_projected(work)
            }
        };
        if projected {
            ProtocolSchedulerStep::CompleteReadyResidence
        } else {
            ProtocolSchedulerStep::Wait
        }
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
            && self.renderer_output_index(source).is_some()
            && work.renderer_delivery_predecessor().is_none()
        {
            match work.into_renderer_fenced_output() {
                Ok(output) => {
                    let predecessors = output.predecessors;
                    let events = output.events;
                    let publication = self
                        .protocol_residences
                        .iter_mut()
                        .find_map(|residence| match residence {
                            ProtocolSchedulerResidence::RendererOutputPublication(work)
                                if work.renderer_output_cursor == source =>
                            {
                                Some(work)
                            }
                            _ => None,
                        })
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
        self.protocol_residences
            .push_back(ProtocolSchedulerResidence::ProtocolWork { work });
    }

    #[cfg(test)]
    pub(super) fn pop_next_protocol_residence(&mut self) -> Option<ProtocolSchedulerResidence> {
        self.protocol_residences.pop_front()
    }

    pub(super) fn take_protocol_residence_at(
        &mut self,
        index: usize,
    ) -> Option<ProtocolSchedulerResidence> {
        self.protocol_residences.remove(index)
    }
}
