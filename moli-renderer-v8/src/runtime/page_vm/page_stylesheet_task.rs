use crate::page_resource_completion::{
    PageResourceCompletionOutputEffect, PageResourceCompletionPostCheckpointEffect,
    PageResourceCompletionTurnAction, RendererPageResourceCompletionOwner,
};
use crate::page_task_queue::{
    PageConnectedStyleEventTargetEffect, PageConnectedStyleEventTurnAction,
    PageConnectedStyleEventTurnOutcome, PageStylesheetNetworkingTargetEffect,
    RendererPageConnectedStyleEventTask, RendererPageStylesheetNetworkingTask,
};
use crate::runtime::RendererOwnerResourceActivitySource;

use super::{IntoPageTaskCompletion, PageTaskCompletion, PageVm};

impl IntoPageTaskCompletion for PageConnectedStyleEventTurnAction {
    fn into_page_task_completion(self) -> PageTaskCompletion {
        match self.target_effect {
            PageConnectedStyleEventTargetEffect::DispatchedToCurrentOwner { .. } => {
                PageTaskCompletion::CallbackCompletion
            }
            PageConnectedStyleEventTargetEffect::CurrentOwnerHadNoEvent { .. } => {
                PageTaskCompletion::CheckpointOnly
            }
            PageConnectedStyleEventTargetEffect::DiscardedStaleOwner => {
                PageTaskCompletion::NoCompletion
            }
        }
    }
}

impl PageVm {
    pub(super) async fn finish_selected_page_connected_style_event_task(
        &mut self,
        action: PageConnectedStyleEventTurnAction,
        loader: &crate::network::ResourceRequestClient,
    ) -> anyhow::Result<()> {
        let event_owner = action.owner;
        let targeted_current_owner = !matches!(
            action.target_effect,
            PageConnectedStyleEventTargetEffect::DiscardedStaleOwner
        );
        self.finish_selected_page_task_completion(action.into_page_task_completion(), loader)
            .await?;
        if targeted_current_owner {
            // A load/error listener or one of its Promise reactions can
            // connect another style/link owner. Preserve the established
            // connected-style task boundary by admitting that follow-up only
            // after the callback checkpoint and runtime reconciliation.
            self.vm_mut()
                .prime_document_lifecycle_and_publish_stylesheets();
            self.resume_stylesheet_blocked_parser(event_owner).await?;
        }
        Ok(())
    }

    /// The phase-one parser has its own continuation. document.open() and
    /// setDocumentContent can start a later parser without one. A checkpoint
    /// or an event handler can also replace the owner before we reach here.
    pub(super) async fn resume_stylesheet_blocked_parser(
        &mut self,
        owner: crate::page_task_queue::RendererPageStylesheetTaskOwner,
    ) -> anyhow::Result<()> {
        if self
            .vm()
            .stylesheet_task_owner_is_current(self.document_lifecycle.identity().document, owner)
            && self.vm().current_main_document_task_owner() == Some(owner.document_owner())
            && self
                .vm()
                .document_runtime
                .main_parser_continuation_producer()
                .is_none()
        {
            self.run_ready_document_write_stylesheet_blocked_script()
                .await?;
        }
        Ok(())
    }

    pub(super) fn apply_stylesheet_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        task: RendererPageStylesheetNetworkingTask,
    ) -> PageResourceCompletionTurnAction {
        let target = task.owner();
        let root = self.document_lifecycle.identity().document;
        // A retired stylesheet can still own historical network accounting.
        let capture = PageResourceCompletionOutputEffect::CaptureRequired;
        match self
            .vm_mut()
            .apply_page_stylesheet_networking_task(root, task)
        {
            PageStylesheetNetworkingTargetEffect::AppliedToCurrentOwner => {
                PageResourceCompletionTurnAction::applied(source, owner, capture)
                    .with_post_checkpoint_effect(
                        PageResourceCompletionPostCheckpointEffect::ResumeStylesheetBlockedParser(
                            target,
                        ),
                    )
            }
            PageStylesheetNetworkingTargetEffect::RecordedForStaleOwner => {
                PageResourceCompletionTurnAction::discarded_stale(source, owner, None, capture)
            }
        }
    }

    pub(super) fn apply_css_image_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        completion: crate::native_bridge::CssImageDecodeCompletion,
    ) -> PageResourceCompletionTurnAction {
        let current = self.current_page_resource_completion_owner(owner);
        let output = PageResourceCompletionOutputEffect::None;
        if current != Some(owner) {
            return PageResourceCompletionTurnAction::discarded_stale(
                source, owner, current, output,
            );
        }
        if self.vm_mut().apply_css_image_decode(completion) {
            PageResourceCompletionTurnAction::applied(source, owner, output)
        } else {
            PageResourceCompletionTurnAction::current_owner_without_payload(source, owner, output)
        }
    }

    pub(in crate::runtime) fn apply_selected_page_connected_style_event_turn(
        &mut self,
        task: RendererPageConnectedStyleEventTask,
    ) -> anyhow::Result<PageConnectedStyleEventTurnOutcome> {
        let owner = task.owner();
        let root_document = self.document_lifecycle.identity().document;
        let target_effect = self
            .vm_mut()
            .apply_page_connected_style_event_task_body(root_document, task);
        let action = PageConnectedStyleEventTurnAction {
            owner,
            target_effect,
        };
        Ok(PageConnectedStyleEventTurnOutcome::new(action))
    }
}
