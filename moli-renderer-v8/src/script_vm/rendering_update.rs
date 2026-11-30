use anyhow::{Result, anyhow, ensure};

use super::ScriptVm;
use crate::page_task_queue::{
    RendererPageAnimationPlaybackEventTask, RendererPageRenderingUpdateOwner,
    RendererPageRenderingUpdateTaskId, RendererPageRenderingUpdateTaskKind,
};
use crate::runtime::AuthorizedCurrentPageRenderingUpdate;
use crate::v8_execution_watchdog::V8ExecutionWatchdog;

mod opportunity;
mod pre_animation;
mod realtime_resize;

impl ScriptVm {
    pub(crate) fn apply_animation_playback_event_task(
        &mut self,
        task: RendererPageAnimationPlaybackEventTask,
    ) -> Result<bool> {
        self.with_default_context_scope(|scope, host_ptr| {
            Ok(unsafe { &mut *host_ptr }.dispatch_animation_playback_event_task(scope, task))
        })
    }

    // Callback scopes perform cleanup. A timed-out listener or microtask must
    // still stop the current batch before we enter any more author code.
    pub(crate) fn ensure_rendering_dispatch_active(scope: &v8::PinScope<'_, '_>) -> Result<()> {
        ensure!(
            !V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
                && !scope.is_execution_terminating(),
            "environment event dispatch was terminated"
        );
        Ok(())
    }

    pub(crate) fn current_rendering_opportunity(
        &self,
        root_document: crate::runtime::RendererDocumentToken,
    ) -> Option<crate::page_task_queue::RendererPageRenderingUpdateTask> {
        let host = self._context_host.borrow();
        let (id, current) = host.current_rendering_opportunity()?;
        let target = host.rendering_document_target(current)?;
        Some(
            crate::page_task_queue::RendererPageRenderingUpdateTask::new(
                RendererPageRenderingUpdateOwner::new(root_document, target),
                id,
                RendererPageRenderingUpdateTaskKind::FrameLifecycle,
            ),
        )
    }

    pub(super) fn queue_main_document_post_parse_autofocus_best_effort(
        &mut self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) {
        use crate::native_bridge::PostParseAutofocusAdmission;

        let admission = self
            ._context_host
            .borrow_mut()
            .queue_main_document_post_parse_autofocus(owner);
        match admission {
            PostParseAutofocusAdmission::Published
            | PostParseAutofocusAdmission::NotNeeded
            | PostParseAutofocusAdmission::StaleOwner => {}
            PostParseAutofocusAdmission::RouteClosed => self.record_runtime_warning(format_args!(
                "post-parse autofocus rendering route closed for {owner:?}"
            )),
        }
    }

    pub(crate) fn current_pending_rendering_update_owner(
        &self,
        task_id: RendererPageRenderingUpdateTaskId,
        root_document: crate::runtime::RendererDocumentToken,
    ) -> Option<(
        RendererPageRenderingUpdateOwner,
        RendererPageRenderingUpdateTaskKind,
    )> {
        let (target, kind) = self
            ._context_host
            .borrow()
            .current_pending_rendering_update_task(task_id)?;
        Some((
            RendererPageRenderingUpdateOwner::new(root_document, target),
            kind,
        ))
    }

    /// Apply only one authorized rendering update's callback-visible body.
    ///
    /// Listener cleanup runs inside the body. The selected Page-task dispatcher
    /// retains the final checkpoint, child synchronization and runtime follow-up.
    pub(crate) fn apply_current_rendering_update_body(
        &mut self,
        authorization: AuthorizedCurrentPageRenderingUpdate,
    ) -> Result<bool> {
        let task = authorization.into_task();
        let owner = task.owner();
        if task.kind() == RendererPageRenderingUpdateTaskKind::FrameLifecycle {
            let (_, target) = self
                ._context_host
                .borrow()
                .current_rendering_opportunity()
                .filter(|(id, _)| *id == task.task_id())
                .ok_or_else(|| anyhow!("frame lost its authorized Document"))?;
            return self.apply_rendering_opportunity(task.task_id(), target);
        }
        if task.kind() == RendererPageRenderingUpdateTaskKind::DocumentReveal
            && let Some(target) = owner.target().generation()
            && target.dispatch_scope() == crate::native_bridge::OwnerDispatchScope::Top
            && self
                .prepare_main_document_event(
                    crate::host::EventTargetHandle::Window,
                    crate::host::EventTargetHandle::Window,
                    "pagereveal",
                )
                .is_none()
            && self
                ._context_host
                .borrow()
                .can_apply_unobserved_document_reveal(target)
        {
            return self
                ._context_host
                .borrow_mut()
                .apply_unobserved_document_reveal(task.task_id(), target)
                .ok_or_else(|| {
                    anyhow!("authorized native document reveal lost its exact payload")
                });
        }
        self.with_native_callback_scope(|scope, host_ptr| {
            V8ExecutionWatchdog::with_lifecycle_budget(scope, "rendering event dispatch", |scope| {
                unsafe { &mut *host_ptr }
                    .apply_authorized_rendering_update(
                        scope,
                        host_ptr,
                        task.task_id(),
                        owner.target(),
                        task.kind(),
                    )?
                    .ok_or_else(|| anyhow!("authorized rendering update lost its exact payload"))
            })
        })
    }

    pub(crate) fn discard_stale_rendering_update_task(
        &mut self,
        task_id: RendererPageRenderingUpdateTaskId,
    ) -> bool {
        self._context_host
            .borrow_mut()
            .discard_pending_rendering_update_task(task_id)
    }
}
