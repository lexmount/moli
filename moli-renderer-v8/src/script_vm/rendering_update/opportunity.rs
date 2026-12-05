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
        if !self
            ._context_host
            .borrow()
            .begin_rendering_opportunity(id, root)?
        {
            return Ok(false);
        }
        let documents = self
            ._context_host
            .borrow()
            .rendering_opportunity_documents(id, root);
        let result = self
            .with_native_callback_scope(|scope, host_ptr| {
                Self::run_rendering_phases(scope, host_ptr, id, root, &documents)
            })
            .and_then(|mut invoked| {
                if !self._context_host.borrow().layout_policy().is_realtime() {
                    for (target, _) in documents {
                        invoked |= self.finish_document_rendering_update(target)?;
                    }
                }
                Ok(invoked)
            });
        self._context_host
            .borrow()
            .finish_rendering_opportunity(id, root, result.is_ok());
        result
    }

    fn finish_document_rendering_update(
        &mut self,
        target: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        let mut invoked = false;
        let host = self._context_host.borrow();
        if !host.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        ) {
            return Ok(false);
        }
        let Some(animation_owner) =
            host.current_window_execution_context_owner(target.dispatch_scope())
        else {
            return Ok(false);
        };
        drop(host);
        if crate::observer_runtime::document_has_rendering_observers(
            &mut self._context_host.borrow_mut(),
            animation_owner,
        ) {
            // Keep a single deadline across callbacks, their microtasks, error
            // reporting and repeated layout. A callback can keep adding deeper
            // targets indefinitely even though each individual broadcast ends.
            let watchdog = self.with_default_context_scope(|scope, _| {
                Ok(crate::v8_execution_watchdog::V8ExecutionWatchdog::arm(
                    crate::v8_execution_watchdog::V8ExecutionWatchdogKind::RenderingObservers,
                    scope.thread_safe_handle(),
                    crate::v8_execution_watchdog::SCRIPT_TURN_WATCHDOG_TIMEOUT,
                ))
            })?;
            let mut depth = 0;
            loop {
                let current = self.with_default_context_scope(|scope, host_ptr| {
                    if scope.is_execution_terminating() {
                        return Ok(None);
                    }
                    let document = {
                        let host = unsafe { &mut *host_ptr };
                        host.resolve_current_rendering_update_context(scope, target)
                            .map(|(document, _)| {
                                host.top_level_document_for_document(document)
                                    .unwrap_or(document)
                            })
                    };
                    let Some(document) = document else {
                        return Ok(None);
                    };
                    let mut documents = crate::observer_runtime::rendering_observer_documents(
                        scope,
                        host_ptr,
                        animation_owner,
                    );
                    documents.push(document);
                    documents.sort_by_key(|document| document.index());
                    documents.dedup();
                    Ok(Some(documents))
                })?;
                let Some(documents) = current else {
                    break;
                };
                for document in documents {
                    let request = {
                        let host = self._context_host.borrow();
                        host.layout_policy().uses_real_layout().then(|| {
                            moli_layout::LayoutPassRequest::new(
                                host.layout_viewport_for_document(document),
                                moli_layout::LayoutFlushReason::RenderingUpdate,
                            )
                        })
                    };
                    if let Some(request) = request {
                        self.with_fresh_document_layout_pass(document, request, |_| Ok(()))?;
                    }
                }
                let broadcast = self.with_default_context_scope(|scope, host_ptr| {
                    Ok(
                        crate::context_bootstrap::broadcast_document_resize_observers(
                            scope,
                            host_ptr,
                            target,
                            animation_owner,
                            depth,
                        )?,
                    )
                })?;
                invoked |= broadcast.invoked;
                if let Some(next_depth) = broadcast.shallowest_depth {
                    depth = next_depth;
                } else {
                    if broadcast.skipped {
                        self.with_default_context_scope(|scope, host_ptr| {
                            if !scope.is_execution_terminating() {
                                crate::context_bootstrap::report_document_resize_observer_loop_error(scope, host_ptr, target);
                            }
                            Ok(())
                        })?;
                        invoked = true;
                    }
                    break;
                }
            }
            if watchdog.disarm()
                == crate::v8_execution_watchdog::V8ExecutionWatchdogOutcome::TimedOut
            {
                tracing::warn!("rendering observers exceeded their execution deadline");
            }
        }
        self.with_native_callback_scope(|scope, host_ptr| {
            let checks = unsafe { &*host_ptr }.take_rendering_events(
                target,
                crate::native_bridge::RenderingEventPhase::FocusFixup,
            );
            for check in checks {
                invoked |=
                    unsafe { &mut *host_ptr }.dispatch_rendering_event(scope, host_ptr, check);
            }
            crate::observer_runtime::update_document_intersections(
                scope,
                host_ptr,
                target,
                animation_owner,
            )?;
            Ok(invoked)
        })
    }

    fn run_rendering_phases(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
        documents: &[(WindowDocumentTaskTarget, crate::document_runtime::DomHandle)],
    ) -> Result<bool> {
        // One monotonic sample per opportunity, then each target Window's
        // internal time origin. Neither performance nor Date is read from JS.
        let epoch_ms = moli_time::monotonic_epoch_millis_at(unsafe { &*host_ptr }.animation_time());
        let mut invoked =
            unsafe { &mut *host_ptr }.reveal_rendering_documents(scope, host_ptr, documents);
        invoked |= Self::run_pre_animation_phases(scope, host_ptr, id, root)?;
        invoked |= Self::run_video_frame_callbacks(scope, host_ptr, id, root, epoch_ms);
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
        invoked |= Self::run_realtime_focus_fixup(scope, host_ptr, id, root)?;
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

    fn run_video_frame_callbacks(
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
        while let Some(target) = unsafe { &*host_ptr }.rendering_document(id, root, index) {
            index += 1;
            let host = unsafe { &mut *host_ptr };
            if !host.rendering_opportunity_is_current(id, root) {
                break;
            }
            if !host.rendering_target_is_runnable(target)
                || !host.document_has_ready_video_frame_callbacks(target)
            {
                continue;
            }
            let Some((_, context)) = host.resolve_current_rendering_update_context(scope, target)
            else {
                continue;
            };
            let scope = &mut v8::ContextScope::new(scope, context);
            let Some(clock) = moli_webapi::performance::clock::current(scope) else {
                continue;
            };
            let timestamp = clock.relative_millis(epoch_ms);
            let dispatch_scope = target.dispatch_scope();
            let previous = dispatch_scope.enter(scope);
            invoked |= PageScriptHost::dispatch_video_frame_callbacks(
                scope, host_ptr, target, clock, timestamp,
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
        while let Some(target) = unsafe { &*host_ptr }.rendering_document(id, root, index) {
            if !unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
                break;
            }
            index += 1;
            invoked |=
                unsafe { &mut *host_ptr }.dispatch_rendering_focus_fixup(scope, host_ptr, target);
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
                || !host.rendering_opportunity_is_current(id, root)
            {
                break;
            }
            let candidates = revealed_lazy_image_load_candidates(host, document);
            if candidates.is_empty() {
                continue;
            }

            // Keep one budget across all candidate documents.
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
