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
