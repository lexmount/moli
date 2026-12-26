use anyhow::{Result, ensure};

use super::ScriptVm;
use crate::{
    frame_owner_model::{
        FrameDocumentDomContentLoadedLifecycleAction, FrameDocumentInteractiveLifecycleAction,
        FrameDocumentLifecycleAction, FrameDocumentLifecycleTaskEffect,
    },
    page_task_queue::{RendererPageChildDocumentLifecycleTarget, RendererPageChildFrameTaskTarget},
    runtime::AuthorizedCurrentPageChildDocumentLifecycle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChildDocumentLifecycleRunOutcome {
    ConsumedWithoutEvent,
    EventDispatched,
}

pub(super) struct ChildDocumentLifecycleOwner<'vm> {
    vm: &'vm mut ScriptVm,
}

impl<'vm> ChildDocumentLifecycleOwner<'vm> {
    pub(super) fn new(vm: &'vm mut ScriptVm) -> Self {
        Self { vm }
    }

    pub(super) fn notify_parser_stop_action(
        &mut self,
        action: FrameDocumentInteractiveLifecycleAction,
    ) -> bool {
        self.vm
            ._context_host
            .borrow_mut()
            .queue_child_document_interactive_lifecycle_action(action)
    }
}

impl ScriptVm {
    pub(crate) fn current_child_document_lifecycle_target(
        &self,
        expected: RendererPageChildDocumentLifecycleTarget,
    ) -> Option<RendererPageChildDocumentLifecycleTarget> {
        let target = self
            ._context_host
            .borrow()
            .current_child_document_lifecycle_target(expected)?;
        self.child_frame_realm_store
            .context_for_owner_realm_id(target.realm_id())
            .is_some_and(|realm| {
                realm.child_handle == target.child_handle()
                    && realm.local_window_id == target.document_owner().local_window_id
            })
            .then_some(target)
    }

    pub(crate) fn apply_current_child_document_lifecycle(
        &mut self,
        authorization: AuthorizedCurrentPageChildDocumentLifecycle,
    ) -> Result<ChildDocumentLifecycleRunOutcome> {
        let task = authorization.into_task();
        let RendererPageChildFrameTaskTarget::DocumentLifecycle(target) = task.owner().target()
        else {
            unreachable!("lifecycle executor received another child-frame task kind")
        };
        let action = target.action();
        let context_host = self._context_host.clone();
        let effect = self.with_frame_realm_scope(target.realm_id(), move |scope, _host_ptr| {
            let mut host = context_host.borrow_mut();
            ensure!(
                host.child_document_lifecycle_action_is_current(action),
                "authorized child lifecycle action lost its exact pending transition"
            );
            Ok(host.run_child_document_lifecycle_action(scope, action))
        })?;
        ensure!(
            effect != FrameDocumentLifecycleTaskEffect::NotApplied,
            "authorized child lifecycle action was not applied"
        );
        if let FrameDocumentLifecycleAction::DomContentLoaded(action) = action {
            self.request_child_css_images_before_load(action);
        }

        Ok(match effect {
            FrameDocumentLifecycleTaskEffect::EventDispatched => {
                ChildDocumentLifecycleRunOutcome::EventDispatched
            }
            FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent => {
                ChildDocumentLifecycleRunOutcome::ConsumedWithoutEvent
            }
            FrameDocumentLifecycleTaskEffect::NotApplied => unreachable!(),
        })
    }

    fn request_child_css_images_before_load(
        &mut self,
        action: FrameDocumentDomContentLoadedLifecycleAction,
    ) {
        let document = {
            let host = self._context_host.borrow();
            let child_handle = action.child_handle();
            (host.current_child_document_task_owner(child_handle) == Some(action.owner()))
                .then(|| host.child_browsing_context_document_handle(child_handle))
                .flatten()
        };

        if let Some(document) = document {
            self.request_css_images_before_load(document);
        }
    }

    /// Drive one child lifecycle body in a low-level ScriptVm fixture.
    ///
    /// This consumes the production source entry but does not submit the
    /// selected Page task's checkpoint/callback completion. Page behavior
    /// tests must use the production selected-task dispatcher.
    #[cfg(test)]
    pub(crate) fn run_child_document_lifecycle_body_for_test(&mut self) -> Result<Option<()>> {
        let source = self
            ._page_task_residence_for_executor_test
            .as_ref()
            .expect("child lifecycle fixture must retain its production Page source")
            .task_sources();
        let Some(task) = source.take_scheduler_task_for_executor_test(|descriptor| {
            matches!(
                descriptor,
                crate::page_task_queue::RendererPageReadyDescriptor::ChildFrameTask {
                    owner,
                    ..
                } if matches!(
                    owner.target(),
                    RendererPageChildFrameTaskTarget::DocumentLifecycle(_)
                )
            )
        }) else {
            return Ok(None);
        };
        let crate::page_task_queue::RendererPageSchedulerTask::ChildFrameTask(task) = task else {
            unreachable!("child-frame descriptor must dequeue its own family source")
        };
        let RendererPageChildFrameTaskTarget::DocumentLifecycle(target) = task.owner().target()
        else {
            unreachable!("lifecycle selector must only dequeue lifecycle tasks")
        };
        if self.current_child_document_lifecycle_target(target) == Some(target) {
            return self
                .apply_current_child_document_lifecycle(
                    AuthorizedCurrentPageChildDocumentLifecycle::new_for_executor_test(task),
                )
                .map(|_| Some(()));
        }
        Ok(Some(()))
    }
}
