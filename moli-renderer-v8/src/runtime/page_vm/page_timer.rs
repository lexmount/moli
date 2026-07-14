use std::time::Instant;

use anyhow::Result;

use crate::runtime::PageOwnerTurnOutcome;

use super::PageVm;

/// Result of executing the ready timer selected by the Page scheduler.
///
/// The ready queue retains the exact Document/realm-bound payload. The descriptor
/// carries the exact ready admission and revalidates it before taking the payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::runtime) enum PageTimerTurnAction {
    Consumed { deadline: Instant },
    NoLongerRunnable { expected: moli_time::ReadyTimerHead },
}

impl PageVm {
    /// Run the exact ready timer selected by the post-parse lifecycle's
    /// classic-defer schedule ranges, then commit the ordinary callback task
    /// completion once.
    pub(in crate::runtime) async fn run_classic_defer_timer_before_domcontentloaded(
        &mut self,
        loader: &crate::network::ResourceRequestClient,
    ) -> Result<()> {
        let body = self.vm_mut().run_next_classic_defer_timer_callback_body()?;
        ensure!(
            body.consumed_heap_head(),
            "a ready classic-defer timer selected before DOMContentLoaded must consume its heap entry"
        );
        self.finish_selected_page_callback_task(loader).await
    }

    /// Execute one already-selected timer body without committing its
    /// task-end checkpoint.
    ///
    /// `Consumed` means the validated timer was removed; its exact
    /// callback realm may have retired before execution. The central selected
    /// Page-task dispatcher owns the single callback completion for every
    /// consumed timer turn.
    pub(in crate::runtime) fn apply_selected_page_timer_turn(
        &mut self,
        expected: moli_time::ReadyTimerHead,
    ) -> Result<PageOwnerTurnOutcome<PageTimerTurnAction>> {
        let body = self.vm_mut().run_next_due_timer_callback_body(expected)?;
        let action = if body.consumed_ready_timer() {
            PageTimerTurnAction::Consumed {
                deadline: expected.deadline,
            }
        } else {
            PageTimerTurnAction::NoLongerRunnable { expected }
        };
        Ok(PageOwnerTurnOutcome::new(action))
    }
}
