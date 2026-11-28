use moli_core::RendererOutputTransportMessage;
use tokio::sync::mpsc;

use super::{CdpScheduler, ProtocolOutputSequence, protocol_residence::ProtocolSchedulerStep};

/// Connection-local scheduling state shared by CDP, BiDi and Classic adapters.
///
/// The protocol scheduler owns concrete output and browser-owner work. This
/// driver owns only the asynchronous adapter boundary needed to select that
/// work in a later adapter turn:
///
/// - one coalesced self-turn signal.
///
/// Exact load interests stay with the scheduler queue until their shared
/// owner workflow hands off its output.
///
/// It never stores a renderer publication, Page task capability or protocol
/// transport route. Independent Pages may therefore wait for load in parallel,
/// and switching a Classic connection to BiDi keeps the observations alive.
pub(crate) struct ProtocolAdapterScheduler {
    turn_tx: mpsc::UnboundedSender<()>,
    turn_rx: mpsc::UnboundedReceiver<()>,
    turn_scheduled: bool,
}

pub(crate) enum ProtocolAdapterSchedulerInput {
    Turn,
}

/// Result of consuming one shared adapter-scheduler input.
///
pub(crate) enum ProtocolAdapterSchedulerAdvance {
    Idle,
    ProtocolResidenceCompleted(ProtocolOutputSequence),
}

impl Default for ProtocolAdapterScheduler {
    fn default() -> Self {
        let (turn_tx, turn_rx) = mpsc::unbounded_channel();
        Self {
            turn_tx,
            turn_rx,
            turn_scheduled: false,
        }
    }
}

impl ProtocolAdapterScheduler {
    /// Coalesces scheduler readiness into one later adapter turn.
    ///
    /// Sending through a local channel returns control to the adapter loop;
    /// work never executes recursively inside its producer.
    pub(crate) fn schedule_turn_if_needed(
        &mut self,
        scheduler: &CdpScheduler,
        exclusive_owner_turn: bool,
    ) {
        if exclusive_owner_turn {
            return;
        }
        let step = self.next_scheduler_step(scheduler);
        if self.turn_scheduled || step == ProtocolSchedulerStep::Wait {
            return;
        }
        if moli_trace::cdp_runtime_trace_enabled() {
            tracing::info!(
                target: "moli_cdp_runtime",
                stage = "protocol_adapter_turn_schedule",
                step = ?step,
            );
        }
        self.turn_scheduled = true;
        let turn_tx = self.turn_tx.clone();
        tokio::task::spawn_local(async move {
            let _ = turn_tx.send(());
        });
    }

    /// Waits for the coalesced adapter turn. Owner work and load terminals
    /// arrive through the shared protocol task supervisor.
    pub(crate) async fn recv_input(&mut self) -> ProtocolAdapterSchedulerInput {
        if !self.turn_scheduled {
            return std::future::pending().await;
        }
        self.turn_rx
            .recv()
            .await
            .expect("shared adapter self-turn channel must remain open");
        ProtocolAdapterSchedulerInput::Turn
    }

    pub(crate) fn ingest_renderer_publication(
        &mut self,
        scheduler: &mut CdpScheduler,
        publication: RendererOutputTransportMessage,
    ) -> ProtocolOutputSequence {
        scheduler.ingest_renderer_publication_for_scheduler(publication)
    }

    /// Consumes one input and advances at most one concrete scheduler
    /// residence.
    ///
    pub(crate) fn advance_input(
        &mut self,
        scheduler: &mut CdpScheduler,
        input: ProtocolAdapterSchedulerInput,
    ) -> ProtocolAdapterSchedulerAdvance {
        match input {
            ProtocolAdapterSchedulerInput::Turn => {
                self.turn_scheduled = false;
                self.advance_turn(scheduler)
            }
        }
    }

    fn advance_turn(&mut self, scheduler: &mut CdpScheduler) -> ProtocolAdapterSchedulerAdvance {
        match self.next_scheduler_step(scheduler) {
            ProtocolSchedulerStep::CompleteReadyResidence => {
                ProtocolAdapterSchedulerAdvance::ProtocolResidenceCompleted(
                    scheduler.complete_next_protocol_residence(),
                )
            }
            ProtocolSchedulerStep::Wait => ProtocolAdapterSchedulerAdvance::Idle,
        }
    }

    /// Returns the next concrete-residence transition this adapter may drive.
    /// Exact `load_predecessors` in `CdpScheduler` provide the target-local
    /// ordering; the adapter must not add a connection-wide capacity gate.
    fn next_scheduler_step(&self, scheduler: &CdpScheduler) -> ProtocolSchedulerStep {
        scheduler.next_protocol_scheduler_step()
    }
}

#[cfg(test)]
mod tests {
    use moli_core::{PageId, RendererOutputCursor, RendererOutputStreamIdentity};
    use moli_protocol::{
        CdpConnection, ProtocolSchedulerWork, test_support::root_frame_stopped_loading_work,
    };
    use tokio::task::LocalSet;

    use super::{
        ProtocolAdapterScheduler, ProtocolAdapterSchedulerAdvance, ProtocolAdapterSchedulerInput,
    };
    use crate::cdp_scheduler::{CdpScheduler, protocol_residence::ProtocolSchedulerStep};

    fn protocol_observation(publish_sequence: u64) -> ProtocolSchedulerWork {
        root_frame_stopped_loading_work(
            publish_sequence,
            vec![Some("SID-adapter".to_owned())],
            "FRAME-adapter".to_owned(),
            "LOADER-adapter".to_owned(),
        )
    }

    #[test]
    fn pending_renderer_load_projection_allows_independent_protocol_work() {
        let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
        let stream =
            RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(7));
        let cursor = RendererOutputCursor::new_for_test(stream, 1);
        scheduler
            .queues
            .enqueue_pending_renderer_output_projection(cursor);
        scheduler.apply_protocol_work_publications(vec![protocol_observation(1)]);
        let adapter = ProtocolAdapterScheduler::default();
        assert_eq!(
            adapter.next_scheduler_step(&scheduler),
            ProtocolSchedulerStep::CompleteReadyResidence
        );
        let _ = scheduler.complete_next_protocol_residence();
        assert_eq!(scheduler.queues.renderer_stream_head(stream), Some(cursor));
        assert_eq!(
            adapter.next_scheduler_step(&scheduler),
            ProtocolSchedulerStep::Wait
        );
    }

    #[test]
    fn completing_one_renderer_load_keeps_the_other_stream_pending() {
        let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
        let cursors = [7, 8].map(|id| {
            RendererOutputCursor::new_for_test(
                RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(
                    id,
                )),
                1,
            )
        });
        for cursor in cursors {
            scheduler
                .queues
                .enqueue_pending_renderer_output_projection(cursor);
        }
        assert!(scheduler.queues.complete_renderer_output_projection(
            cursors[1],
            crate::cdp_scheduler::ProtocolOutputSequence::empty()
        ));
        assert!(scheduler.try_deliver_renderer_output(cursors[1]).is_some());
        assert!(scheduler.try_deliver_renderer_output(cursors[0]).is_none());
        assert!(scheduler.try_deliver_renderer_output(cursors[1]).is_none());
        assert_eq!(
            scheduler.queues.renderer_stream_head(cursors[0].stream()),
            Some(cursors[0])
        );
    }

    #[tokio::test]
    async fn idle_adapter_input_remains_pending() {
        let mut adapter = ProtocolAdapterScheduler::default();
        tokio::select! {
            biased;
            _ = adapter.recv_input() => {
                panic!("an idle shared scheduler source must remain pending");
            }
            _ = std::future::ready(()) => {}
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn self_turn_is_coalesced_and_executes_ready_work_without_an_extra_turn() {
        LocalSet::new()
            .run_until(async {
                let (mut scheduler, _protocol_completions) =
                    CdpScheduler::new(CdpConnection::new());
                scheduler.apply_protocol_work_publications(vec![protocol_observation(1)]);
                let mut adapter = ProtocolAdapterScheduler::default();

                adapter.schedule_turn_if_needed(&scheduler, false);
                adapter.schedule_turn_if_needed(&scheduler, false);
                let first = adapter.recv_input().await;
                assert!(matches!(first, ProtocolAdapterSchedulerInput::Turn));
                assert!(matches!(
                    adapter.advance_input(&mut scheduler, first),
                    ProtocolAdapterSchedulerAdvance::ProtocolResidenceCompleted(_)
                ));
                assert!(
                    adapter.turn_rx.try_recv().is_err(),
                    "coalescing must not leave a duplicate adapter turn queued"
                );

                assert_eq!(scheduler.queues.protocol_residence_len(), 0);
                adapter.schedule_turn_if_needed(&scheduler, false);
                assert!(!adapter.turn_scheduled);
            })
            .await;
    }
}
