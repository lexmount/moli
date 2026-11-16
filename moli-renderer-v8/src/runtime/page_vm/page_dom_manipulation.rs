use crate::page_task_queue::{
    PageDomManipulationTurnAction, PageDomManipulationTurnOutcome, PagePromiseRejectionTurnAction,
    RendererPageDomManipulationTask,
};
use crate::{
    frame_owner_model::MainDocumentCompletionCheck,
    page_task_queue::RendererPageMainDocumentTaskOwner,
    runtime::{RendererDocumentLifecycleMilestone, RendererDocumentLifecycleTransition},
    script_vm::MainDocumentLifecycleBody,
};

use super::PageVm;

impl PageVm {
    pub(in crate::runtime) async fn apply_selected_page_dom_manipulation_turn(
        &mut self,
        task: RendererPageDomManipulationTask,
    ) -> anyhow::Result<PageDomManipulationTurnOutcome> {
        match task {
            RendererPageDomManipulationTask::CheckDocumentCompletion(owner) => {
                self.check_selected_document_completion(owner).await?;
                Ok(PageDomManipulationTurnOutcome::new(
                    PageDomManipulationTurnAction::CheckedDocumentCompletion,
                ))
            }
            RendererPageDomManipulationTask::ChildHostLoad(task) => Ok(self
                .apply_selected_page_child_host_load_turn(task)
                .map_action(PageDomManipulationTurnAction::ChildHostLoad)),
            RendererPageDomManipulationTask::ChildDocumentLifecycle(task) => Ok(self
                .apply_selected_page_child_document_lifecycle_turn(task)
                .map_action(PageDomManipulationTurnAction::ChildDocumentLifecycle)),
            RendererPageDomManipulationTask::MainDocumentLifecycle(task) => self
                .apply_selected_page_main_document_lifecycle_turn(task)
                .await
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::MainDocumentLifecycle)
                }),
            RendererPageDomManipulationTask::BroadcastChannel(task) => self
                .apply_selected_page_broadcast_channel_delivery_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::BroadcastChannel)),
            RendererPageDomManipulationTask::PromiseRejection(task) => {
                let action =
                    if task.owner.root_document == self.document_lifecycle.identity().document {
                        self.vm_mut().apply_promise_rejection_task(task)?
                    } else {
                        PagePromiseRejectionTurnAction::Retired
                    };
                Ok(PageDomManipulationTurnOutcome::new(
                    PageDomManipulationTurnAction::PromiseRejection(action),
                ))
            }
            RendererPageDomManipulationTask::CrashReportInitialization(owner) => {
                let settled = owner.root_document == self.document_lifecycle.identity().document
                    && self
                        .vm_mut()
                        .initialize_crash_report_buffer(owner.execution_context)?;
                Ok(PageDomManipulationTurnOutcome::new(
                    PageDomManipulationTurnAction::CrashReportInitialization { settled },
                ))
            }
            RendererPageDomManipulationTask::StorageEvent(task) => self
                .apply_selected_page_storage_event_delivery_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::StorageEvent)),
            RendererPageDomManipulationTask::HashChange(task) => self
                .apply_selected_page_hash_change_delivery_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::HashChange)),
            RendererPageDomManipulationTask::ElementToggle(task) => self
                .apply_selected_page_element_toggle_event_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::ElementToggle)),
            RendererPageDomManipulationTask::FileEntryFileCallback(task) => self
                .apply_selected_page_file_entry_file_callback_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::FileEntryFileCallback)
                }),
            RendererPageDomManipulationTask::ScriptPreparationError(task) => self
                .apply_selected_page_script_preparation_error_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::ScriptPreparationError)
                }),
            RendererPageDomManipulationTask::ObjectResourceSelection(task) => self
                .apply_selected_page_object_resource_selection_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::ObjectResourceSelection)
                }),
            RendererPageDomManipulationTask::ImageLoadEvent(task) => self
                .apply_selected_page_image_load_event_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::ImageLoadEvent)),
            RendererPageDomManipulationTask::ImageDecodeReady {
                root_document,
                id,
                ready,
            } => {
                let settled = root_document == self.document_lifecycle.identity().document
                    && self.vm_mut().apply_image_decode_ready(id, ready)?;
                Ok(PageDomManipulationTurnOutcome::new(
                    PageDomManipulationTurnAction::ImageDecode { settled },
                ))
            }
            RendererPageDomManipulationTask::ImageDecodeRejection { root_document, id } => {
                let rejected = root_document == self.document_lifecycle.identity().document
                    && self.vm_mut().apply_retired_image_decode_rejection(id)?;
                Ok(PageDomManipulationTurnOutcome::new(
                    PageDomManipulationTurnAction::ImageDecode { settled: rejected },
                ))
            }
            RendererPageDomManipulationTask::SvgUseEvent(task) => {
                let dispatched = task.root_document == self.document_lifecycle.identity().document
                    && self.vm_mut().apply_svg_use_event(task)?;
                Ok(PageDomManipulationTurnOutcome::new(
                    PageDomManipulationTurnAction::SvgUseEvent { dispatched },
                ))
            }
            RendererPageDomManipulationTask::PopupDocumentLifecycle(task) => self
                .apply_selected_page_popup_document_lifecycle_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::PopupDocumentLifecycle)
                }),
            RendererPageDomManipulationTask::PopupClose(task) => self
                .apply_selected_page_popup_close_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::PopupClose)),
            RendererPageDomManipulationTask::ConnectedStyleEvent(task) => self
                .apply_selected_page_connected_style_event_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::ConnectedStyleEvent)
                }),
            RendererPageDomManipulationTask::FormNavigation(task) => self
                .apply_selected_page_form_navigation_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::FormNavigation)),
            RendererPageDomManipulationTask::TextTrackDefaultMode(task) => self
                .apply_selected_page_text_track_default_mode_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::TextTrackDefaultMode)
                }),
            RendererPageDomManipulationTask::TextTrackLoad(task) => self
                .apply_selected_page_text_track_load_turn(task)
                .map(|outcome| outcome.map_action(PageDomManipulationTurnAction::TextTrackLoad)),
            RendererPageDomManipulationTask::ViewTransitionUpdate(task) => self
                .apply_selected_page_view_transition_update_turn(task)
                .map(|outcome| {
                    outcome.map_action(PageDomManipulationTurnAction::ViewTransitionUpdate)
                }),
        }
    }
    async fn check_selected_document_completion(
        &mut self,
        owner: RendererPageMainDocumentTaskOwner,
    ) -> anyhow::Result<()> {
        let identity = self.document_lifecycle.identity();
        if owner.root_document() != identity.document {
            return Ok(());
        }
        let document_owner = owner.document_owner();
        match self
            .vm_mut()
            .take_main_document_completion_check(document_owner)
        {
            Some(MainDocumentCompletionCheck::DispatchWindowLoad) => {
                self.execute_main_document_lifecycle_task(MainDocumentLifecycleBody::WindowLoad {
                    owner: document_owner,
                })
                .await?;
                self.vm_mut().publish_post_parse_action_runtime_followups();
            }
            Some(MainDocumentCompletionCheck::FinishLoad) => {
                let transition = self
                    .document_lifecycle
                    .complete_pending_milestone(identity, RendererDocumentLifecycleMilestone::Load);
                if !matches!(transition, RendererDocumentLifecycleTransition::Recorded(_)) {
                    tracing::debug!(?identity, ?transition, "load milestone already settled");
                }
            }
            None => {}
        }
        Ok(())
    }
}
