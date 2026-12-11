use crate::page_task_queue::{
    PageStorageTaskTargetEffect, PageStorageTaskTurnAction, PageStorageTaskTurnOutcome,
    RendererPageStorageTask, RendererPageStorageTaskOwner,
};

use super::{IntoPageTaskCompletion, PageTaskCompletion, PageVm};

/// Proof that the Page arbiter matched a selected storage completion against
/// the exact root PageVm, Window realm, transport generation, and pending OPFS
/// settlement.
pub(crate) struct AuthorizedCurrentPageStorageTask(RendererPageStorageTask);

impl AuthorizedCurrentPageStorageTask {
    fn new(task: RendererPageStorageTask) -> Self {
        Self(task)
    }

    pub(crate) fn into_task(self) -> RendererPageStorageTask {
        self.0
    }

    #[cfg(test)]
    pub(crate) fn new_for_executor_test(task: RendererPageStorageTask) -> Self {
        Self(task)
    }
}

impl IntoPageTaskCompletion for PageStorageTaskTurnAction {
    fn into_page_task_completion(self) -> PageTaskCompletion {
        match self.target_effect {
            PageStorageTaskTargetEffect::SettledCurrentOwner => {
                // Resolving or rejecting the OPFS Promise is the storage task
                // body. Promise reactions belong to this task's ordinary
                // event-loop checkpoint; OPFS does not own a generic runtime
                // work drain after that checkpoint.
                PageTaskCompletion::CheckpointOnly
            }
            PageStorageTaskTargetEffect::IgnoredStaleOwner { .. } => {
                PageTaskCompletion::NoCompletion
            }
        }
    }
}

impl PageVm {
    fn current_page_storage_task_owner(
        &self,
        expected: RendererPageStorageTaskOwner,
    ) -> Option<RendererPageStorageTaskOwner> {
        let execution_context = self
            .vm()
            .current_pending_storage_task_execution_context(expected.task())?;
        Some(RendererPageStorageTaskOwner::new(
            self.document_lifecycle.identity().document,
            execution_context,
            expected.task(),
        ))
    }

    pub(in crate::runtime) fn apply_selected_page_storage_task_turn(
        &mut self,
        task: RendererPageStorageTask,
    ) -> anyhow::Result<PageStorageTaskTurnOutcome> {
        let owner = task.owner();
        let current_owner = self.current_page_storage_task_owner(owner);
        let target_effect = if current_owner == Some(owner) {
            self.vm_mut()
                .apply_current_storage_task_body(AuthorizedCurrentPageStorageTask::new(task))?;
            PageStorageTaskTargetEffect::SettledCurrentOwner
        } else {
            // A root mismatch means the PageVm-local task id belongs to
            // another namespace and must not touch this pending map. Within
            // the same root, exact owner cleanup is safe and releases a
            // resolver retained by a retired realm.
            if owner.root_document() == self.document_lifecycle.identity().document {
                self.vm_mut().discard_stale_storage_task(owner);
            }
            tracing::debug!(
                ?owner,
                ?current_owner,
                "discarded stale exact-owner OPFS task"
            );
            PageStorageTaskTargetEffect::IgnoredStaleOwner { current_owner }
        };
        let action = PageStorageTaskTurnAction {
            owner,
            target_effect,
        };
        Ok(PageStorageTaskTurnOutcome::new(action))
    }
}
