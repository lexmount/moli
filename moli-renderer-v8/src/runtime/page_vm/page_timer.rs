use std::time::Instant;

use anyhow::{Result, ensure};

use crate::runtime::PageOwnerTurnOutcome;

use super::PageVm;

/// Result of executing the ready timer selected by the Page scheduler.
///
/// The ready queue retains the exact Document/realm-bound payload. The descriptor
/// carries the exact ready admission and revalidates it before taking the payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::runtime) enum PageTimerTurnAction {
    Consumed {
        deadline: Instant,
        root_document: crate::runtime::RendererDocumentToken,
        popup_parser_completions: Vec<crate::native_bridge::PopupDocumentParserCompletion>,
    },
    NoLongerRunnable {
        expected: moli_time::ReadyTimerHead,
    },
}

impl PageVm {
    /// Run the exact ready timer selected by the post-parse lifecycle's
    /// classic-defer schedule ranges, then commit the ordinary callback task
    /// completion once.
    pub(in crate::runtime) async fn run_classic_defer_timer_before_domcontentloaded(
        &mut self,
        loader: &crate::network::ResourceRequestClient,
    ) -> Result<()> {
        let root_document = self.document_lifecycle.identity().document;
        let nesting_scope = self.vm().timer_nesting_scope_for_task();
        let body = self.vm_mut().run_next_classic_defer_timer_callback_body()?;
        ensure!(
            body.consumed_ready_timer(),
            "a ready classic-defer timer selected before DOMContentLoaded must consume its ready entry"
        );
        let completions = self.vm_mut().take_completed_popup_javascript_url_parsers();
        self.finish_timer_callback_task(root_document, completions, nesting_scope, loader)
            .await
    }

    pub(super) async fn finish_timer_callback_task(
        &mut self,
        root_document: crate::runtime::RendererDocumentToken,
        completions: Vec<crate::native_bridge::PopupDocumentParserCompletion>,
        nesting_scope: crate::timer_nesting::TimerNestingScope,
        loader: &crate::network::ResourceRequestClient,
    ) -> Result<()> {
        if completions.is_empty() {
            self.vm_mut()
                .finish_selected_page_timer_callback_task(loader, nesting_scope)
                .await?;
            self.absorb_parser_no_execution_runs();
            return Ok(());
        }
        let checkpoint = self
            .vm_mut()
            .finish_page_resource_completion_callback_checkpoint();
        drop(nesting_scope);
        checkpoint?;
        self.absorb_parser_no_execution_runs();
        if root_document == self.document_lifecycle.identity().document {
            for completion in completions {
                let step = self.vm_mut().begin_popup_document_interactive(completion)?;
                self.finish_popup_document_lifecycle_step(step)?;
            }
        }
        Ok(())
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
        let root_document = self.document_lifecycle.identity().document;
        let body = self.vm_mut().run_next_due_timer_callback_body(expected)?;
        let action = if body.consumed_ready_timer() {
            PageTimerTurnAction::Consumed {
                deadline: expected.deadline,
                root_document,
                popup_parser_completions: self
                    .vm_mut()
                    .take_completed_popup_javascript_url_parsers(),
            }
        } else {
            PageTimerTurnAction::NoLongerRunnable { expected }
        };
        Ok(PageOwnerTurnOutcome::new(action))
    }
}
