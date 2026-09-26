use anyhow::{Result, anyhow};

use super::ScriptVm;
use crate::{
    native_bridge::{
        PageScriptHost, WindowDocumentTaskTarget,
        element::{
            focused_target_remains_focusable, queue_revealed_lazy_image_load,
            revealed_lazy_image_load_candidates,
        },
    },
    page_task_queue::RendererPageRenderingUpdateTaskId,
    v8_execution_watchdog::V8ExecutionWatchdog,
    webidl_callback_execution::PreparedWebIdlCallbackExecution,
};

impl ScriptVm {
    pub(super) fn apply_rendering_opportunity(
        &mut self,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        let _animation_time = self.enter_animation_task_time(true);
        self.with_native_callback_scope(|scope, host_ptr| {
            if !unsafe { &*host_ptr }.begin_rendering_opportunity(id, root)? {
                return Ok(false);
            }
            // Only the owning Rc/raw pointer crosses callbacks. In particular,
            // no registry, Host, style or layout RefCell guard survives JS.
            let result =
                Self::run_rendering_phases(scope, host_ptr, id, root).map(|mut invoked| {
                    let mut index = 0;
                    while let Some(target) =
                        unsafe { &*host_ptr }.rendering_document(id, root, index)
                    {
                        index += 1;
                        let checks = unsafe { &*host_ptr }.take_rendering_events(
                            target,
                            crate::native_bridge::RenderingEventPhase::FocusFixup,
                        );
                        for check in checks {
                            invoked |= unsafe { &mut *host_ptr }
                                .dispatch_rendering_event(scope, host_ptr, check);
                        }
                    }
                    invoked
                });
            unsafe { &*host_ptr }.finish_rendering_opportunity(id, root, result.is_ok());
            result
        })
    }

    fn run_rendering_phases(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        // One monotonic sample per opportunity, then each target Window's
        // internal time origin. Neither performance nor Date is read from JS.
        let epoch_ms = moli_time::monotonic_epoch_millis_at(unsafe { &*host_ptr }.animation_time());
        let mut invoked = Self::run_pre_animation_phases(scope, host_ptr, id, root)?;
        let mut next_document_index = 0;
        while let Some(target) =
            unsafe { &*host_ptr }.rendering_document(id, root, next_document_index)
        {
            let document_index = next_document_index;
            next_document_index += 1;
            if !unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
                break;
            }
            let handles = unsafe { &*host_ptr }.animation_frame_handles(target);
            if handles.is_empty() {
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
            let clock = binding
                .with_current_scope(scope, host_ptr, |scope, _| {
                    moli_webapi::performance::clock::current(scope)
                })
                .flatten()
                .ok_or_else(|| anyhow!("animation frame target has no native clock"))?;
            let timestamp = clock.relative_millis(epoch_ms);

            for handle in handles {
                if !unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
                    break;
                }
                // document.open keeps the same callback map and current keys.
                // Resolve only the target explicitly transferred by that
                // transaction; navigation must not select a replacement map.
                let Some(target) =
                    unsafe { &*host_ptr }.rendering_document(id, root, document_index)
                else {
                    break;
                };
                let Some(callback) = unsafe { &*host_ptr }.take_animation_frame(target, handle)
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
                invoke_animation_frame(
                    scope,
                    &callback,
                    timestamp,
                    unsafe { &*host_ptr }.layout_policy().is_realtime(),
                )?;
            }
        }
        // Mock and Lazy share all callback phases but never force a visual
        // layout, observers or resource preparation to deliver them.
        if !unsafe { &*host_ptr }.layout_policy().is_realtime() {
            return Ok(invoked);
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
        Self::queue_focus_fixup_after_layout(host_ptr);
        if unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
            crate::observer_runtime::sample_realtime_intersections(scope, host_ptr)?;
        }
        let host = unsafe { &*host_ptr };
        if host.rendering_opportunity_is_current(id, root)
            && host.realtime_opportunity_has_source_changes()
        {
            Self::admit_realtime_lazy_images(scope, host_ptr, id, root)?;
        }
        if unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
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
        #[cfg(feature = "devtools")]
        if unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root)
            && unsafe { &*host_ptr }.realtime_opportunity_has_source_changes()
        {
            invoked |= Self::refresh_stationary_pointer(scope, host_ptr)?;
        }
        Ok(invoked)
    }

    /// Blink probes the focused element at the end of layout. Rendering-driven
    /// focusability changes (media queries, loaded stylesheets, transitions)
    /// have no mutation of their own; DOM mutations queue this check directly.
    fn queue_focus_fixup_after_layout(host_ptr: *mut PageScriptHost) {
        let host = unsafe { &*host_ptr };
        let Some(active) = host.active_element_handle() else {
            return;
        };
        if focused_target_remains_focusable(host, active) {
            return;
        }
        unsafe { &mut *host_ptr }.queue_focused_element_check(active);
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
                || !host.rendering_opportunity_is_current(id, root)
            {
                break;
            }
            let candidates = revealed_lazy_image_load_candidates(host, document);
            if candidates.is_empty() {
                continue;
            }

            // Admission can synchronously deliver a child Document's CSP
            // event. Use one budget, starting with the first actual candidate.
            let watchdog =
                watchdog.get_or_insert_with(|| V8ExecutionWatchdog::arm_lifecycle(scope));
            let finished = watchdog.with_callback_dispatch_budget(scope, |scope| {
                for handle in candidates {
                    if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
                        || scope.is_execution_terminating()
                        || !unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root)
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
    realtime: bool,
) -> Result<()> {
    use crate::v8_execution_watchdog::{V8ExecutionWatchdogKind, V8ExecutionWatchdogOutcome};
    let watchdog = if realtime {
        V8ExecutionWatchdog::arm_lifecycle(scope)
    } else {
        V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::AnimationFrameCallback,
            scope.thread_safe_handle(),
            std::time::Duration::from_secs(8),
        )
    };
    watchdog.with_callback_dispatch_budget(scope, |scope| {
        let arguments = [v8::Number::new(scope, timestamp).into()];
        let receiver = v8::undefined(scope).into();
        callback.invoke_and_report(
            scope,
            "animation frame",
            "requestAnimationFrame",
            receiver,
            &arguments,
        );
    });
    if realtime {
        return watchdog.finish_lifecycle("animation frame callback");
    }
    // A timed-out callback on an on-demand page must not cancel the rest of the batch.
    if watchdog.disarm() == V8ExecutionWatchdogOutcome::TimedOut {
        tracing::warn!("animation frame callback exceeded its execution deadline");
    }
    Ok(())
}
