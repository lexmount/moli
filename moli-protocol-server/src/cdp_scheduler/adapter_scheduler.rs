use std::convert::Infallible;

use moli_core::RendererOutputTransportMessage;
use tokio::sync::mpsc;

use super::{
    CdpScheduler, ProtocolOutputSequence,
    protocol_residence::{FencedDelivery, ProtocolSchedulerStep},
};

/// Coalesces ready output and owner actions into a later adapter turn.
/// CDP, BiDi and Classic share the same per-connection queues.
pub(crate) struct ProtocolAdapterScheduler {
    turn_tx: mpsc::UnboundedSender<()>,
    turn_rx: mpsc::UnboundedReceiver<()>,
    turn_scheduled: bool,
}

pub(crate) enum ProtocolAdapterSchedulerInput {
    Turn,
}

/// Result of consuming one shared adapter-scheduler input.
pub(crate) enum ProtocolAdapterSchedulerAdvance<T = Infallible> {
    Idle,
    ProtocolResidenceCompleted(ProtocolOutputSequence),
    Delivery(FencedDelivery<T>),
}

impl ProtocolAdapterSchedulerAdvance {
    pub(crate) fn into_protocol_output(self) -> ProtocolOutputSequence {
        match self {
            Self::Idle => ProtocolOutputSequence::empty(),
            Self::ProtocolResidenceCompleted(output) => output,
            Self::Delivery(delivery) => match delivery.payload {},
        }
    }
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
    pub(crate) fn schedule_turn_if_needed<T>(
        &mut self,
        scheduler: &CdpScheduler<T>,
        exclusive_owner_turn: bool,
    ) {
        if exclusive_owner_turn || self.turn_scheduled {
            return;
        }
        let step = self.next_scheduler_step(scheduler);
        if step == ProtocolSchedulerStep::Wait {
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

    /// Waits for the coalesced adapter turn.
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

    pub(crate) fn ingest_renderer_publication<T>(
        &mut self,
        scheduler: &mut CdpScheduler<T>,
        publication: RendererOutputTransportMessage,
    ) -> ProtocolOutputSequence {
        scheduler.ingest_renderer_publication(publication)
    }

    /// Advances at most one ready output or owner action.
    pub(crate) fn advance_input<T>(
        &mut self,
        scheduler: &mut CdpScheduler<T>,
        input: ProtocolAdapterSchedulerInput,
    ) -> ProtocolAdapterSchedulerAdvance<T> {
        match input {
            ProtocolAdapterSchedulerInput::Turn => {
                self.turn_scheduled = false;
                self.advance_turn(scheduler)
            }
        }
    }

    fn advance_turn<T>(
        &mut self,
        scheduler: &mut CdpScheduler<T>,
    ) -> ProtocolAdapterSchedulerAdvance<T> {
        scheduler
            .try_advance_ready_turn_with_delivery()
            .unwrap_or(ProtocolAdapterSchedulerAdvance::Idle)
    }

    fn next_scheduler_step<T>(&self, scheduler: &CdpScheduler<T>) -> ProtocolSchedulerStep {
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
