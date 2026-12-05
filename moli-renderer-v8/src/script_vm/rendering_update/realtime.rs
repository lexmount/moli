use anyhow::{Result, anyhow};

use super::ScriptVm;
use crate::{
    context_bootstrap::current_window_performance_time_origin_seed,
    native_bridge::{
        PageScriptHost, WindowDocumentTaskTarget,
        element::{queue_revealed_lazy_image_load, revealed_lazy_image_load_candidates},
    },
    page_task_queue::RendererPageRenderingUpdateTaskId,
    v8_execution_watchdog::V8ExecutionWatchdog,
    webidl_callback_execution::{PreparedWebIdlCallbackExecution, WebIdlCallbackExecutionOutcome},
};

impl ScriptVm {
    pub(super) fn apply_realtime_rendering_opportunity(
        &mut self,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        self.with_default_context_scope(|scope, host_ptr| {
            if !unsafe { &*host_ptr }.begin_realtime_rendering_opportunity(id, root)? {
                return Ok(false);
            }
            // Only the owning Rc/raw pointer crosses callbacks. In particular,
            // no registry, Host, style or layout RefCell guard survives JS.
            let result = Self::run_realtime_rendering_phases(scope, host_ptr, id, root);
            unsafe { &*host_ptr }.finish_realtime_rendering_opportunity(id, root, result.is_ok());
            result
        })
    }

    fn run_realtime_rendering_phases(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        // One monotonic sample per opportunity, then each target Window's
        // internal time origin. Neither performance nor Date is read from JS.
        let epoch_ms = moli_time::monotonic_timestamp_seconds() * 1000.0;
        let mut invoked =
            Self::run_realtime_pre_animation_phases(scope, host_ptr, id, root, epoch_ms)?;
        invoked |= Self::run_realtime_video_frame_callbacks(scope, host_ptr, id, root, epoch_ms);
        let mut next_document_index = 0;
        while let Some(target) =
            unsafe { &*host_ptr }.realtime_rendering_document(id, root, next_document_index)
        {
            let document_index = next_document_index;
            next_document_index += 1;
            if !unsafe { &*host_ptr }.realtime_rendering_opportunity_is_current(id, root) {
                break;
            }
            let handles = unsafe { &*host_ptr }.realtime_animation_frame_handles(target);
            if handles.is_empty()
                && !unsafe { &*host_ptr }.has_pending_realtime_script_animation_frame(target)
            {
                continue;
            }
            let binding = {
                let host = unsafe { &*host_ptr };
                host.current_window_execution_context_owner(target.dispatch_scope())
                    .and_then(|owner| {
                        host.clone_window_execution_context_binding(
                            scope,
                            owner,
                            target.dispatch_scope(),
                        )
                    })
            };
            let Some(binding) = binding else {
                continue;
            };
            let origin = binding
                .with_current_scope(scope, host_ptr, |scope, _| {
                    current_window_performance_time_origin_seed(scope)
                })
                .flatten()
                .ok_or_else(|| anyhow!("animation frame target has no native time origin"))?;
            let timestamp = moli_time::relative_dom_time_millis(epoch_ms, origin);
            invoked |= unsafe { &mut *host_ptr }
                .sample_animations_for_realtime_frame(scope, host_ptr, target, epoch_ms);

            for handle in handles {
                if !unsafe { &*host_ptr }.realtime_rendering_opportunity_is_current(id, root) {
                    break;
                }
                // document.open keeps the same callback map and current keys.
                // Resolve only the target explicitly transferred by that
                // transaction; navigation must not select a replacement map.
                let Some(target) =
                    unsafe { &*host_ptr }.realtime_rendering_document(id, root, document_index)
                else {
                    break;
                };
                let Some(callback) =
                    unsafe { &*host_ptr }.take_realtime_animation_frame(target, handle)
                else {
                    continue;
                };
                if !callback.relevant_identity().is_some_and(|identity| {
                    let host = unsafe { &*host_ptr };
                    host.window_execution_context_identity_is_current(identity)
                        && host.owner_scripting_enabled(identity.dispatch_scope())
                }) {
                    continue;
                }
                let Some(callback) = callback.prepare_execution(scope, host_ptr, None) else {
                    continue;
                };
                if !callback.is_current(scope) {
                    continue;
                }
                invoked = true;
                invoke_animation_frame(scope, &callback, timestamp)?;
                // Explicit microtask policy requires embedder cleanup after
                // each callback, including a reported exception. This is not
                // the Page task completion and does not pump other tasks.
                Self::perform_microtask_checkpoints(scope, None)?;
            }
        }
        unsafe { &*host_ptr }.run_realtime_layout_phase(id, root)?;
        let resize_invoked = Self::run_realtime_resize_observer_phases(scope, host_ptr, id, root)?;
        if resize_invoked {
            // RO and its loop-error handler can change geometry after the last
            // gather. Refresh later consumers without restarting this batch's
            // depth loop or consuming other Documents' pending RO checks.
            unsafe { &*host_ptr }.run_realtime_layout_phase(id, root)?;
        }
        invoked |= resize_invoked;
        invoked |= Self::run_realtime_focus_fixup(scope, host_ptr, id, root)?;
        if unsafe { &*host_ptr }.realtime_rendering_opportunity_is_current(id, root) {
            crate::observer_runtime::sample_realtime_intersections(scope, host_ptr)?;
        }
        let host = unsafe { &*host_ptr };
        if host.realtime_rendering_opportunity_is_current(id, root)
            && host.realtime_opportunity_has_source_changes()
        {
            Self::admit_realtime_lazy_images(scope, host_ptr, id, root)?;
        }
        if unsafe { &*host_ptr }.realtime_rendering_opportunity_is_current(id, root) {
            let images = unsafe { &*host_ptr }.take_realtime_css_image_preparation();
            if let Some(images) = images {
                crate::document_runtime::DocumentRuntime::prepare_css_images_in_current_scope(
                    scope, host_ptr, &images, true,
                );
            }
            // Layout has published the actual child viewports, and rAF/RO may
            // have changed CSS font sources. Admit those resources through the
            // existing owner-checked loader after sampling this frame. A ready
            // font invalidates geometry and requests its own next opportunity;
            // synchronous getters never start resource or callback work.
            crate::document_runtime::DocumentRuntime::reconcile_document_web_fonts_in_current_scope(
                scope, host_ptr,
            );
        }
        Ok(invoked)
    }

    fn run_realtime_video_frame_callbacks(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
        epoch_ms: f64,
    ) -> bool {
        if !unsafe { &*host_ptr }.has_ready_video_frame_callbacks() {
            return false;
        }
        let mut invoked = false;
        let mut index = 0;
        while let Some(target) = unsafe { &*host_ptr }.realtime_rendering_document(id, root, index)
        {
            index += 1;
            let host = unsafe { &mut *host_ptr };
            if !host.realtime_rendering_opportunity_is_current(id, root) {
                break;
            }
            if !host.realtime_rendering_target_is_runnable(target)
                || !host.document_has_ready_video_frame_callbacks(target)
            {
                continue;
            }
            let Some((_, context)) = host.resolve_current_rendering_update_context(scope, target)
            else {
                continue;
            };
            let scope = &mut v8::ContextScope::new(scope, context);
            let Some(origin) = current_window_performance_time_origin_seed(scope) else {
                continue;
            };
            let timestamp = moli_time::relative_dom_time_millis(epoch_ms, origin);
            let dispatch_scope = target.dispatch_scope();
            let previous = dispatch_scope.enter(scope);
            invoked |= PageScriptHost::dispatch_video_frame_callbacks(
                scope, host_ptr, target, origin, timestamp,
            );
            dispatch_scope.restore(scope, previous);
        }
        invoked
    }

    fn run_realtime_focus_fixup(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        unsafe { &*host_ptr }.begin_realtime_focus_fixup();
        let mut index = 0;
        let mut invoked = false;
        while let Some(target) = unsafe { &*host_ptr }.realtime_rendering_document(id, root, index)
        {
            if !unsafe { &*host_ptr }.realtime_rendering_opportunity_is_current(id, root) {
                break;
            }
            index += 1;
            invoked |= unsafe { &mut *host_ptr }
                .dispatch_rendering_focus_fixup(scope, host_ptr, target, None);
        }
        unsafe { &*host_ptr }.finish_realtime_focus_fixup(id, root, invoked)?;
        Ok(invoked)
    }

    fn admit_realtime_lazy_images(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<()> {
        // Use the final screen sample, including children added in this frame.
        let documents = unsafe { &*host_ptr }.active_layout_document_handles();
        let mut watchdog = None;
        for document in documents {
            let host = unsafe { &*host_ptr };
            if watchdog
                .as_ref()
                .is_some_and(V8ExecutionWatchdog::has_timed_out)
                || !host.realtime_rendering_opportunity_is_current(id, root)
            {
                break;
            }
            let candidates = revealed_lazy_image_load_candidates(host, document);
            if candidates.is_empty() {
                continue;
            }

            // Keep one budget across all candidate documents. CSP events
            // have their own task and budget.
            let watchdog =
                watchdog.get_or_insert_with(|| V8ExecutionWatchdog::arm_lifecycle(scope));
            let finished = watchdog.with_callback_dispatch_budget(scope, |scope| {
                for handle in candidates {
                    if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
                        || scope.is_execution_terminating()
                        || !unsafe { &*host_ptr }
                            .realtime_rendering_opportunity_is_current(id, root)
                    {
                        return false;
                    }
                    queue_revealed_lazy_image_load(scope, host_ptr, handle);
                }
                true
            });
            if !finished {
                break;
            }
        }
        if let Some(watchdog) = watchdog {
            watchdog.finish_lifecycle("Realtime lazy image admission")?;
        }
        Ok(())
    }
}

fn invoke_animation_frame(
    scope: &mut v8::PinScope<'_, '_>,
    callback: &PreparedWebIdlCallbackExecution,
    timestamp: f64,
) -> Result<()> {
    V8ExecutionWatchdog::with_lifecycle_budget(scope, "animation frame callback", |scope| {
        let arguments = [v8::Number::new(scope, timestamp).into()];
        let receiver = v8::undefined(scope).into();
        if let WebIdlCallbackExecutionOutcome::Failed(report) = callback.invoke_with_report(
            scope,
            "animation frame",
            "animation frame callback threw",
            "requestAnimationFrame",
            receiver,
            &arguments,
        ) {
            callback.report_exception(scope, "animation frame", report);
        }
        Ok(())
    })
}
