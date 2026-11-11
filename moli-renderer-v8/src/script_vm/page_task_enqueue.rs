use anyhow::{Context, Result, anyhow};
use std::pin::pin;
use std::time::{Duration, Instant};

use super::ScriptVm;
use crate::context_bootstrap::project_document_lifecycle_timing;
use crate::document_runtime::{
    DeferredPageTask, DeferredPageTaskLane, DocumentLifecycleTiming, DocumentRuntime,
    FollowupPageTaskDisposition, NativeEventDispatch,
};
use crate::frame_owner_model::MainDocumentScriptLoadDelayLease;
use crate::host::{EventTargetHandle, HostTimeoutRunResult};
use crate::native_bridge::element::queue_revealed_lazy_media_loads;
use crate::page_task_queue::{PostParseLifecycleWork, PostParsePageOwnedWork};
use crate::planning::PreparedScript;
use crate::script_vm::ImmediateRuntimeScriptWorkSignal;
use crate::v8_execution_watchdog::{
    V8ExecutionWatchdog, V8ExecutionWatchdogKind, V8ExecutionWatchdogOutcome,
};

const LIFECYCLE_EVENT_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(8);

impl ScriptVm {
    pub(crate) fn timer_nesting_scope_for_task(&self) -> crate::timer_nesting::TimerNestingScope {
        self.renderer_document_isolate
            .with_renderer_document_isolate_mut(|isolate| {
                crate::timer_nesting::TimerNestingScope::enter(isolate)
            })
    }

    pub(super) fn prepare_main_document_event<'event>(
        &self,
        target: EventTargetHandle,
        original_target: EventTargetHandle,
        event_type: &'event str,
    ) -> Option<NativeEventDispatch<'event>> {
        let event = self.document_runtime.prepare_native_event_dispatch(
            target,
            original_target,
            event_type,
        );
        // Before any realm exists, only native registrations and source
        // attributes can observe the event. Existing realms may also own
        // retained/adopted wrappers; their callbacks resolve in dispatch.
        (self.current_main_world().is_some()
            || self.document_runtime.native_event_has_observers(&event))
        .then_some(event)
    }

    fn dispatch_native_event_body(&mut self, event: NativeEventDispatch<'_>) -> Result<()> {
        self.with_main_world_document_scope(|scope, host_ptr, document| {
            document
                .dispatch_native_event_in_scope(scope, host_ptr, event)
                .map_err(anyhow::Error::msg)
        })
    }

    fn record_main_document_lifecycle_timing(
        &mut self,
        phase: DocumentLifecycleTiming,
    ) -> Result<()> {
        let timing = self.document_runtime.record_lifecycle_timing(phase);
        self.with_current_main_world_scope(|scope, _| {
            project_document_lifecycle_timing(scope, timing.lifecycle);
            Ok(())
        })
        .map(|_| ())
    }

    pub(super) fn perform_owner_lane_task_microtask_checkpoints(&mut self) -> Result<()> {
        self.with_current_main_world_scope(|scope, _| {
            Self::perform_microtask_checkpoints(scope, None)
        })
        .map(|_| ())
        .context("owner-lane microtask checkpoint failed")
    }

    /// Execute the body of one V8 foreground continuation.
    ///
    /// The selected Page-task dispatcher owns the task-end checkpoint. Keeping
    /// this method body-only prevents a V8 helper from creating an intermediate
    /// checkpoint before the scheduler task has actually completed.
    pub(crate) fn run_v8_foreground_task_body(
        &mut self,
        task: moli_v8_platform::V8ForegroundTask,
    ) -> bool {
        self.run_v8_foreground_task(task)
    }

    /// Perform one selected Page task's agent checkpoint and turn-exit cleanup.
    ///
    /// Callers must invoke this only after a task family has removed every
    /// helper-local checkpoint from the selected task body. The runtime
    /// `page_task_checkpoint` component is the production authority deciding
    /// when this primitive runs.
    pub(crate) fn finish_selected_page_task_checkpoint(
        &mut self,
        boundary: crate::style_engine::StyleInvalidationTurnExitBoundary,
    ) -> Result<()> {
        let result = self.perform_owner_lane_task_microtask_checkpoints();
        self.finish_runtime_turn_with_style_drain(boundary, result)
    }

    /// Finish one selected callback task with its established post-checkpoint
    /// reconciliation.
    ///
    /// This sequence is intentionally distinct from
    /// `finish_selected_page_task_checkpoint()`: child browsing contexts and
    /// runtime scripts produced by Promise reactions do not exist until the
    /// checkpoint has run, while `finish_host_task_turn()` owns the final
    /// runtime/style turn-exit cleanup. No borrow or V8 scope crosses the
    /// asynchronous runtime follow-up.
    pub(crate) async fn finish_selected_page_callback_task(
        &mut self,
        loader: &crate::network::ResourceRequestClient,
    ) -> Result<()> {
        self.perform_owner_lane_task_microtask_checkpoints()?;
        self.finish_selected_page_callback_task_followup(loader)
            .await
    }

    pub(crate) async fn finish_selected_page_timer_callback_task(
        &mut self,
        loader: &crate::network::ResourceRequestClient,
        nesting_scope: crate::timer_nesting::TimerNestingScope,
    ) -> Result<()> {
        let checkpoint = self.perform_owner_lane_task_microtask_checkpoints();
        drop(nesting_scope);
        checkpoint?;
        self.finish_selected_page_callback_task_followup(loader)
            .await
    }

    async fn finish_selected_page_callback_task_followup(
        &mut self,
        loader: &crate::network::ResourceRequestClient,
    ) -> Result<()> {
        self.sync_child_browsing_context_records();
        self.finish_host_task_turn(loader, false).await
    }

    /// Dispatch one Document lifecycle event body without ending its HTML task.
    ///
    /// The main-document lifecycle coordinator owns the ordinary task-end
    /// checkpoint. Keeping this primitive body-only prevents DCL and
    /// `readystatechange` helpers from silently becoming a second completion
    /// authority. Parser completion admits DCL to the DOM task source after
    /// finishing its own task-end checkpoint.
    pub(super) fn dispatch_document_lifecycle_event_body(
        &mut self,
        event_type: &str,
    ) -> Result<()> {
        if event_type == "DOMContentLoaded" {
            self.record_main_document_lifecycle_timing(
                DocumentLifecycleTiming::DomContentLoadedStart,
            )?;
        }
        let target = EventTargetHandle::Node(self.document_runtime.document_handle());
        let Some(event) = self.prepare_main_document_event(target, target, event_type) else {
            return Ok(());
        };
        let document_owner = self.current_main_document_task_owner();
        let watchdog = self
            .renderer_document_isolate
            .with_renderer_document_isolate_mut(|isolate| {
                let scope = pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                V8ExecutionWatchdog::arm(
                    V8ExecutionWatchdogKind::LifecycleEvent,
                    scope.thread_safe_handle(),
                    LIFECYCLE_EVENT_WATCHDOG_TIMEOUT,
                )
            });
        let watchdog_timeout = watchdog.timeout();
        let result = self.dispatch_native_event_body(event);
        let timed_out = watchdog.disarm() == V8ExecutionWatchdogOutcome::TimedOut;
        result?;
        if timed_out {
            anyhow::bail!(
                "document lifecycle event `{event_type}` exceeded {:?} and was terminated",
                watchdog_timeout
            );
        }
        if event_type == "DOMContentLoaded"
            && let Some(owner) = document_owner
        {
            self._context_host
                .borrow_mut()
                .enable_service_worker_client_message_queue_for_document(
                    crate::native_bridge::OwnerDispatchScope::Top,
                    crate::native_bridge::WindowDocumentOwner::Frame(owner),
                );
        }
        Ok(())
    }

    /// Publish the event-end timing that is intentionally observable only
    /// after the owning lifecycle task's checkpoint.
    pub(super) fn record_document_lifecycle_event_end(&mut self, event_type: &str) {
        if event_type != "DOMContentLoaded" {
            return;
        }
        let _ = self
            .record_main_document_lifecycle_timing(DocumentLifecycleTiming::DomContentLoadedEnd);
    }

    /// Compatibility boundary for direct ScriptVm fixtures. Production
    /// lifecycle work uses the body-only primitive and a typed coordinator.
    #[cfg(test)]
    pub(super) fn dispatch_document_lifecycle_event(&mut self, event_type: &str) -> Result<()> {
        self.dispatch_document_lifecycle_event_body(event_type)?;
        self.perform_owner_lane_task_microtask_checkpoints()
            .with_context(|| {
                format!("document lifecycle event `{event_type}` microtask checkpoint failed")
            })?;
        self.record_document_lifecycle_event_end(event_type);
        Ok(())
    }

    pub(super) fn dispatch_document_lifecycle_event_body_best_effort(
        &mut self,
        event_type: &str,
    ) -> super::MainDocumentLifecycleEventDispatch {
        if let Err(error) = self.dispatch_document_lifecycle_event_body(event_type) {
            self.record_runtime_warning(format_args!(
                "document lifecycle event dispatch failed for `{event_type}`: {error}"
            ));
            return super::MainDocumentLifecycleEventDispatch::FailedBestEffort;
        }
        super::MainDocumentLifecycleEventDispatch::Completed
    }

    pub(super) fn queue_current_main_document_image_load_events(&mut self) -> Result<()> {
        if self.current_main_world().is_none() {
            let has_resources = self
                .document_runtime
                .dom_host()
                .dom()
                .nodes()
                .iter()
                .any(|node| {
                    node.is_connected()
                        && node
                            .as_element()
                            .is_some_and(|element| element.is_image_resource_element())
                });
            if !has_resources {
                return Ok(());
            }
        }
        self.with_main_world_document_scope(|scope, host_ptr, document_runtime| {
            document_runtime.queue_current_main_document_image_load_events(scope, host_ptr);
            Ok(())
        })
    }

    pub(super) fn queue_current_main_document_media_loads(&mut self) -> Result<()> {
        if self.current_main_world().is_none() {
            let has_resources = self
                .document_runtime
                .dom_host()
                .dom()
                .nodes()
                .iter()
                .any(|node| {
                    node.is_connected()
                        && node.as_element().is_some_and(|element| {
                            element.is_html_element("audio")
                                || element.is_html_element("video")
                                || element.is_html_element("track")
                        })
                });
            if !has_resources {
                return Ok(());
            }
        }
        self.with_main_world_document_scope(|scope, host_ptr, document_runtime| {
            document_runtime.queue_current_main_document_media_loads(scope, host_ptr);
            Ok(())
        })
    }

    /// Dispatch the Window `load` body without crossing the load-to-pageshow
    /// lifecycle checkpoint.
    pub(super) fn dispatch_window_load_event_body(&mut self) -> Result<()> {
        let document = self.document_runtime.document_handle();
        let roots = self
            ._context_host
            .borrow()
            .svg_document_load_roots(document);
        let observes_svg_load = !roots.is_empty()
            && (self.current_main_world().is_some()
                || roots.iter().any(|&root| {
                    let target = EventTargetHandle::Node(root);
                    self.prepare_main_document_event(target, target, "load")
                        .is_some()
                }));
        if observes_svg_load
            && !self.with_default_context_scope(|scope, host_ptr| {
                Ok(unsafe { &mut *host_ptr }.dispatch_svg_document_load_roots(
                    scope,
                    crate::native_bridge::OwnerDispatchScope::Top,
                    document,
                    &roots,
                ))
            })?
        {
            return Ok(());
        }
        self.record_main_document_lifecycle_timing(DocumentLifecycleTiming::LoadStart)?;
        let document = EventTargetHandle::Node(document);
        if let Some(event) =
            self.prepare_main_document_event(EventTargetHandle::Window, document, "load")
        {
            self.dispatch_native_event_body(event)?;
        }
        self.with_current_main_world_scope(|scope, host_ptr| {
            queue_revealed_lazy_media_loads(scope, host_ptr);
            Ok(())
        })
        .map(|_| ())
    }

    /// Publish load event-end and dispatch the non-persisted `pageshow` body.
    ///
    /// The caller must have completed the explicit load-to-pageshow lifecycle
    /// checkpoint. This method deliberately does not perform the final task-end
    /// checkpoint after pageshow.
    pub(super) fn dispatch_window_pageshow_event_body(&mut self) -> Result<()> {
        self.record_main_document_lifecycle_timing(DocumentLifecycleTiming::LoadEnd)?;
        let document = EventTargetHandle::Node(self.document_runtime.document_handle());
        let Some(event) =
            self.prepare_main_document_event(EventTargetHandle::Window, document, "pageshow")
        else {
            return Ok(());
        };
        self.dispatch_native_event_body(event)
    }

    /// Compatibility wrapper for direct ScriptVm fixtures. Production
    /// ordinary lifecycle work uses `dispatch_window_load_event_body()` and
    /// receives its final task-end from the lifecycle coordinator.
    #[cfg(test)]
    pub(super) fn dispatch_window_load_event(&mut self) -> Result<()> {
        self.dispatch_window_load_event_body()?;
        self.perform_owner_lane_task_microtask_checkpoints()?;
        self.dispatch_window_pageshow_event_body()?;
        self.perform_owner_lane_task_microtask_checkpoints()
    }

    pub(super) fn dispatch_window_load_event_body_best_effort(
        &mut self,
    ) -> super::MainDocumentLifecycleEventDispatch {
        if let Err(error) = self.dispatch_window_load_event_body() {
            self.record_runtime_warning(format_args!("window load dispatch failed: {error}"));
            return super::MainDocumentLifecycleEventDispatch::FailedBestEffort;
        }
        super::MainDocumentLifecycleEventDispatch::Completed
    }

    pub(super) fn dispatch_window_pageshow_event_body_best_effort(
        &mut self,
    ) -> super::MainDocumentLifecycleEventDispatch {
        if let Err(error) = self.dispatch_window_pageshow_event_body() {
            self.record_runtime_warning(format_args!("window pageshow dispatch failed: {error}"));
            return super::MainDocumentLifecycleEventDispatch::FailedBestEffort;
        }
        super::MainDocumentLifecycleEventDispatch::Completed
    }

    pub(super) fn merge_followup_task_disposition(
        disposition: &mut FollowupPageTaskDisposition,
        next: FollowupPageTaskDisposition,
    ) {
        match next {
            FollowupPageTaskDisposition::Skipped => {}
            FollowupPageTaskDisposition::Deferred => {
                *disposition = FollowupPageTaskDisposition::Deferred;
            }
            FollowupPageTaskDisposition::Enqueued => {
                if *disposition == FollowupPageTaskDisposition::Skipped {
                    *disposition = FollowupPageTaskDisposition::Enqueued;
                }
            }
        }
    }

    fn deferred_lifecycle_work_for_lane(
        work: PostParseLifecycleWork,
        lane: DeferredPageTaskLane,
    ) -> Result<DeferredPageTask> {
        DeferredPageTask::page_owned_work(PostParsePageOwnedWork::lifecycle_work(work), lane)
            .ok_or_else(|| anyhow!("parser-boundary lifecycle work must execute at its concrete parser task boundary"))
    }

    #[cfg(test)]
    fn deferred_page_owned_work_for_lane(
        work: PostParsePageOwnedWork,
        lane: DeferredPageTaskLane,
    ) -> Result<DeferredPageTask> {
        DeferredPageTask::page_owned_work(work, lane).ok_or_else(|| {
            anyhow!(
                "parser-boundary page-owned work must execute at its concrete parser task boundary"
            )
        })
    }

    fn enqueue_deferred_page_task(&mut self, task: DeferredPageTask) {
        let (lane, work) = task.into_parts();
        match lane {
            DeferredPageTaskLane::ParserBoundary => {
                unreachable!(
                    "DeferredPageTask constructor rejects parser-boundary work before storage"
                );
            }
            DeferredPageTaskLane::PreDomContentLoaded => {
                self.document_runtime
                    .enqueue_parser_owned_pre_domcontentloaded_page_owned_work(work);
            }
            DeferredPageTaskLane::PostDomContentLoaded => {
                self.enqueue_main_document_runtime_work(work);
            }
        }
    }

    pub(super) fn enqueue_main_document_runtime_work(&mut self, work: PostParsePageOwnedWork) {
        let Some(document_owner) = self.current_main_document_task_owner() else {
            self.record_runtime_warning(format_args!(
                "dropping post-DCL runtime work without a current main Document owner"
            ));
            return;
        };
        let producer = self
            .post_domcontentloaded_page_task_tx
            .bind_main_document_runtime_producer(document_owner);
        if producer.send_post_parse_work_when_ready(work).is_err() {
            self.record_runtime_warning(format_args!(
                "main-Document runtime work could not bind its ready-source admission"
            ));
        }
    }

    pub(crate) fn enqueue_runtime_script_work_continuation(&mut self) {
        let Some(document_owner) = self.current_main_document_task_owner() else {
            self.record_runtime_warning(format_args!(
                "dropping runtime continuation without a current main Document owner"
            ));
            return;
        };
        if self.queued_main_document_runtime_continuation_owner == Some(document_owner) {
            return;
        }
        let continuation = self
            .page_runtime_wake_tx
            .bind_main_document_runtime_continuation(document_owner);
        if continuation.send_runtime_script_continuation().is_ok() {
            self.queued_main_document_runtime_continuation_owner = Some(document_owner);
        } else {
            self.record_runtime_warning(format_args!(
                "main-Document runtime route closed before its continuation was accepted"
            ));
        }
    }

    /// Publish one durable scheduler token for the current main Document's
    /// parser-owned module queue.
    ///
    /// The underlying scheduler store may contain several ready actions. One
    /// token authorizes one action. When a ready tail remains, the body
    /// executor may publish its next token before the current selected-task
    /// checkpoint; the scheduler cannot select that token until the current
    /// dispatcher returns. The exact-owner guard prevents repeated readiness
    /// observations from duplicating the same head.
    pub(crate) fn enqueue_parser_owned_module_continuation(&mut self) -> bool {
        let Some(document_owner) = self.current_main_document_task_owner() else {
            self.record_runtime_warning(format_args!(
                "parser-owned module continuation became ready without a current main Document owner"
            ));
            return false;
        };
        if self.queued_main_document_parser_module_continuation_owner == Some(document_owner) {
            return true;
        }
        let queued = self
            .page_runtime_wake_tx
            .bind_main_document_runtime_continuation(document_owner)
            .send_parser_owned_module_continuation()
            .is_ok();
        if queued {
            self.queued_main_document_parser_module_continuation_owner = Some(document_owner);
        } else {
            self.record_runtime_warning(format_args!(
                "main-Document runtime route closed before parser module continuation admission"
            ));
        }
        queued
    }

    pub(crate) fn begin_parser_owned_module_continuation_turn(
        &mut self,
        document_owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) {
        if self.queued_main_document_parser_module_continuation_owner == Some(document_owner) {
            self.queued_main_document_parser_module_continuation_owner = None;
        }
    }

    pub(super) fn enqueue_immediate_runtime_script_work_signal(
        &mut self,
        signal: ImmediateRuntimeScriptWorkSignal,
    ) {
        match signal {
            ImmediateRuntimeScriptWorkSignal::StablePageTurnContinuation => {
                self.enqueue_runtime_script_work_continuation();
            }
        }
    }

    pub(super) fn enqueue_runtime_script_work_continuation_if_ready(&mut self) {
        self.enqueue_immediate_runtime_script_work_signal(
            ImmediateRuntimeScriptWorkSignal::StablePageTurnContinuation,
        );
    }

    #[cfg(test)]
    pub(super) fn enqueue_page_owned_work_or_defer(
        &mut self,
        work: PostParsePageOwnedWork,
        lane: DeferredPageTaskLane,
    ) -> Result<FollowupPageTaskDisposition> {
        let mut ready_task = None;
        let deferred_task = Self::deferred_page_owned_work_for_lane(work, lane)?;
        let disposition = self
            .document_runtime
            .deferred_page_tasks_mut()
            .enqueue_or_defer(deferred_task, |task| ready_task = Some(task));
        if let Some(task) = ready_task {
            self.enqueue_deferred_page_task(task);
        }
        Ok(disposition)
    }

    pub(super) fn enqueue_lifecycle_work_or_defer(
        &mut self,
        work: PostParseLifecycleWork,
        lane: DeferredPageTaskLane,
    ) -> Result<FollowupPageTaskDisposition> {
        let mut ready_task = None;
        let deferred_task = Self::deferred_lifecycle_work_for_lane(work, lane)?;
        let disposition = self
            .document_runtime
            .deferred_page_tasks_mut()
            .enqueue_or_defer(deferred_task, |task| ready_task = Some(task));
        if let Some(task) = ready_task {
            self.enqueue_deferred_page_task(task);
        }
        Ok(disposition)
    }

    pub(super) fn enqueue_lifecycle_work_items_or_defer(
        &mut self,
        work_items: Vec<PostParseLifecycleWork>,
        lane: DeferredPageTaskLane,
    ) -> Result<FollowupPageTaskDisposition> {
        let mut disposition = FollowupPageTaskDisposition::Skipped;

        for work in work_items {
            Self::merge_followup_task_disposition(
                &mut disposition,
                self.enqueue_lifecycle_work_or_defer(work, lane)?,
            );
        }

        Ok(disposition)
    }

    pub(super) fn drain_deferred_page_tasks(&mut self) -> Result<()> {
        let mut drained = Vec::new();
        self.document_runtime
            .deferred_page_tasks_mut()
            .drain_into(|deferred| drained.push(deferred));
        for deferred in drained {
            self.enqueue_deferred_page_task(deferred);
        }
        if self
            .document_runtime
            .runtime_script_work_mut()
            .is_paused_for_deferred_page_tasks()
            && !self.document_runtime.runtime_script_work_mut().is_idle()
        {
            if self.runtime_script_work_should_signal_immediate_progress() {
                self.enqueue_runtime_script_work_continuation_if_ready();
            }
        } else {
            self.document_runtime
                .runtime_script_work_mut()
                .resume_after_deferred_page_tasks();
        }
        Ok(())
    }

    pub(super) fn refresh_script_vm_local_document_state(&mut self) {
        self.apply_pending_main_document_owner_transitions();
        self.accept_ready_runtime_script_events();
        self.sync_live_document_style_sources_if_pending();
    }

    pub(crate) fn drain_deferred_page_tasks_best_effort(&mut self) {
        if let Err(error) = self.drain_deferred_page_tasks() {
            self.record_runtime_warning(format_args!("deferred page-task drain failed: {error}"));
        }
    }

    pub(super) fn enqueue_script_failure_lifecycle_work_for_prepared_script(
        &mut self,
        script: &PreparedScript,
        message: &str,
        module_failure_policy: Option<crate::host::ModuleFailurePolicy>,
        error_value: Option<crate::types::ScriptErrorValue>,
    ) -> Result<FollowupPageTaskDisposition> {
        self.enqueue_script_failure_lifecycle_work_with_load_delay_binding(
            script,
            message,
            module_failure_policy,
            error_value,
            None,
        )
    }

    pub(super) fn enqueue_script_failure_lifecycle_work_with_load_delay_binding(
        &mut self,
        script: &PreparedScript,
        message: &str,
        module_failure_policy: Option<crate::host::ModuleFailurePolicy>,
        error_value: Option<crate::types::ScriptErrorValue>,
        load_delay_binding: Option<MainDocumentScriptLoadDelayLease>,
    ) -> Result<FollowupPageTaskDisposition> {
        let mut planned_failure_work = self.document_runtime.plan_script_failure_lifecycle_work(
            script,
            message,
            module_failure_policy,
            error_value,
        );
        if let Some(binding) = load_delay_binding {
            planned_failure_work.push(PostParseLifecycleWork::SettleMainDocumentScriptLoadDelay(
                binding,
            ));
        }
        self.enqueue_lifecycle_work_items_or_defer(
            planned_failure_work,
            self.prepared_script_followup_lane(script),
        )
    }

    pub(crate) fn enqueue_script_failure_lifecycle_work_best_effort(
        &mut self,
        script: &PreparedScript,
        message: &str,
        module_failure_policy: Option<crate::host::ModuleFailurePolicy>,
        error_value: Option<crate::types::ScriptErrorValue>,
    ) {
        match self.enqueue_script_failure_lifecycle_work_for_prepared_script(
            script,
            message,
            module_failure_policy,
            error_value,
        ) {
            Ok(FollowupPageTaskDisposition::Skipped) => {}
            Ok(FollowupPageTaskDisposition::Deferred | FollowupPageTaskDisposition::Enqueued) => {}
            Err(error) => {
                self.record_runtime_warning(format_args!(
                    "script failure page-task enqueue failed for `{}`: {error}",
                    script.url
                ));
            }
        }
    }

    pub(super) fn enqueue_script_load_lifecycle_work_for_prepared_script_best_effort(
        &mut self,
        script: &PreparedScript,
    ) -> FollowupPageTaskDisposition {
        self.enqueue_script_load_lifecycle_work_with_load_delay_binding_best_effort(script, None)
    }

    pub(super) fn enqueue_script_load_lifecycle_work_with_load_delay_binding_best_effort(
        &mut self,
        script: &PreparedScript,
        load_delay_binding: Option<MainDocumentScriptLoadDelayLease>,
    ) -> FollowupPageTaskDisposition {
        let mut work_items = Vec::new();
        if let Some(work) = self.plan_script_load_lifecycle_work_for_prepared_script(script) {
            work_items.push(work);
        }
        if let Some(binding) = load_delay_binding {
            work_items.push(PostParseLifecycleWork::SettleMainDocumentScriptLoadDelay(
                binding,
            ));
        }
        if work_items.is_empty() {
            return FollowupPageTaskDisposition::Skipped;
        }
        let enqueue_result = self.enqueue_lifecycle_work_items_or_defer(
            work_items,
            self.prepared_script_followup_lane(script),
        );
        enqueue_result.unwrap_or_else(|error| {
            panic!(
                "validated script terminal work failed to enter its lifecycle lane for `{}`: {error}",
                script.url
            )
        })
    }

    pub(crate) fn enqueue_main_document_script_load_delay_settlement_best_effort(
        &mut self,
        script: &PreparedScript,
        binding: MainDocumentScriptLoadDelayLease,
    ) -> FollowupPageTaskDisposition {
        let owner = binding.owner();
        let kind = binding.kind();
        let load_delay_token = binding.load_delay_token();
        match self.enqueue_lifecycle_work_or_defer(
            PostParseLifecycleWork::SettleMainDocumentScriptLoadDelay(binding),
            self.prepared_script_followup_lane(script),
        ) {
            Ok(disposition) => disposition,
            Err(error) => {
                panic!(
                    "exact script load-delay lease {owner:?}/{kind:?}/{load_delay_token:?} failed to enter its validated lifecycle lane for `{}`: {error}",
                    script.url
                )
            }
        }
    }

    pub(super) fn pause_runtime_script_work_at_followup_task_boundary(
        &mut self,
        disposition: FollowupPageTaskDisposition,
    ) -> bool {
        match disposition {
            FollowupPageTaskDisposition::Skipped => false,
            FollowupPageTaskDisposition::Deferred => {
                self.handle_runtime_script_work_at_explicit_boundary(false);
                true
            }
            FollowupPageTaskDisposition::Enqueued => {
                self.handle_runtime_script_work_at_explicit_boundary(true);
                true
            }
        }
    }

    /// Execute one admitted timer without checkpointing or callback
    /// follow-up.
    ///
    /// Production callers must enter through the selected Page timer task,
    /// which commits the single task-end callback completion.
    pub(super) fn run_next_timeout_body(
        &mut self,
        head: moli_time::ReadyTimerHead,
    ) -> Result<HostTimeoutRunResult> {
        #[cfg(test)]
        if let Some(message) = self.test_next_timeout_failure.take() {
            return Err(anyhow!("{message}"));
        }

        let document_runtime: *mut DocumentRuntime = &mut *self.document_runtime;
        self.with_default_context_scope(|scope, _host_ptr| {
            // SAFETY: the raw pointer is derived from `self.document_runtime` immediately before
            // entering this non-escaping closure.
            // `with_default_context_scope` only
            // creates the V8 context scope and does not access or move
            // `document_runtime`; the render owner lane runs this
            // synchronously on one thread.
            Ok(unsafe { &mut *document_runtime }.run_next_timeout_body(scope, head))
        })
    }

    /// Complete one timer in a low-level ScriptVm fixture without a Page owner
    /// slot.
    ///
    /// This preserves the body -> one checkpoint -> child-sync boundary for
    /// domain tests. PageVm behavior tests must use the production selected
    /// dispatcher so runtime follow-up and replacement reconciliation are not
    /// bypassed.
    #[cfg(test)]
    pub(crate) fn run_next_timeout_for_test(&mut self) -> Result<HostTimeoutRunResult> {
        self.promote_due_timeouts(Instant::now());
        let Some(head) = self.peek_ready_timeout(
            None,
            crate::page_task_queue::RendererPageTimerSelection::AnyReady,
        ) else {
            return Ok(HostTimeoutRunResult::Idle);
        };
        let nesting_scope = self.timer_nesting_scope_for_task();
        let result = self.run_next_timeout_body(head)?;
        if result.consumed_ready_timer() {
            let checkpoint = self.perform_owner_lane_task_microtask_checkpoints();
            drop(nesting_scope);
            checkpoint?;
            self.sync_child_browsing_context_records();
        }
        Ok(result)
    }

    /// Execute one ready timer selected from the closed schedule ranges
    /// recorded around classic defer script execution.
    ///
    /// Like the ordinary timer body, this does not checkpoint or reconcile
    /// callback effects. The PageVm lifecycle owner commits the exact selected
    /// callback completion after this method returns.
    pub(super) fn run_next_timeout_queued_by_classic_defer_script_body(
        &mut self,
    ) -> Result<HostTimeoutRunResult> {
        #[cfg(test)]
        if let Some(message) = self.test_next_timeout_failure.take() {
            return Err(anyhow!("{message}"));
        }

        let document_runtime: *mut DocumentRuntime = &mut *self.document_runtime;
        self.with_default_context_scope(|scope, _host_ptr| {
            // SAFETY: this is the same synchronous, non-escaping
            // document-runtime borrow used by `run_next_timeout_body`; the
            // schedule ranges only narrow which timer may be selected.
            Ok(unsafe { &mut *document_runtime }
                .run_next_timeout_queued_by_classic_defer_script(scope))
        })
    }

    #[cfg(test)]
    pub(super) fn fail_next_timeout_for_testing(&mut self, message: impl Into<String>) {
        self.test_next_timeout_failure = Some(message.into());
    }

    pub(crate) fn ms_to_next_timeout(&self) -> Option<u64> {
        self.document_runtime.ms_to_next_timeout()
    }

    #[cfg(test)]
    pub(crate) fn has_ready_timeout(&self) -> bool {
        self.document_runtime.has_ready_timeout()
    }

    // Rendering wakes are independent of callbacks queued by an API.
    #[cfg(test)]
    pub(crate) fn has_ready_callback_timer(&self) -> bool {
        self.document_runtime.has_ready_callback_timer()
    }

    pub(crate) fn promote_due_timeouts(&mut self, now: Instant) {
        self.document_runtime.promote_due_timeouts(now);
    }

    pub(crate) fn peek_ready_timeout(
        &self,
        kind: Option<moli_time::TaskQueueKind>,
        selection: crate::page_task_queue::RendererPageTimerSelection,
    ) -> Option<moli_time::ReadyTimerHead> {
        self.document_runtime.peek_ready_timeout(kind, selection)
    }

    pub(crate) fn next_timeout_deadline(&self) -> Option<Instant> {
        self.document_runtime.next_timeout_deadline()
    }

    pub(crate) fn record_runtime_warning(&mut self, message: std::fmt::Arguments<'_>) {
        let text = message.to_string();
        let execution_context_id = self.runtime_observable_default_execution_context_id();
        self.runtime_observable_source_queue
            .record_lifecycle_error(text.clone());
        // The queue above is the durable CLI/diagnostic history. Protocol
        // delivery is a separate concrete fact: bind it to the turn and realm
        // that produced the warning instead of waiting for another activity
        // to diff the cumulative queue.
        self._context_host.borrow().append_live_turn_observation(
            crate::runtime::RendererProtocolObservation::RuntimeLifecycleError {
                text,
                execution_context_id,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn runtime_observable_lifecycle_errors_for_testing(&mut self) -> Vec<String> {
        let _ = self.sync_runtime_observable_source_events();
        self.runtime_observable_source_queue
            .lifecycle_error_messages_for_testing()
    }
}

impl ScriptVm {
    /// Reconcile a selected script callback after its existing task body.
    pub(super) fn finish_selected_page_script_callback_checkpoint(&mut self) -> Result<()> {
        let result = self.perform_owner_lane_task_microtask_checkpoints();
        if result.is_ok() {
            self.sync_child_browsing_context_records();
        }
        self.finish_runtime_turn_with_style_drain(
            crate::style_engine::StyleInvalidationTurnExitBoundary::SelectedPageTask,
            result,
        )
    }
}
