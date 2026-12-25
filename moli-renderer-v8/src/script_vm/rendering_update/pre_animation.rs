use anyhow::Result;

use super::ScriptVm;
use crate::{
    context_bootstrap,
    document_runtime::EventTargetHandle,
    native_bridge::{
        OwnerDispatchScope, PageScriptHost, RenderingEventPhase, WindowDocumentTaskTarget,
        WindowExecutionContextBinding,
    },
    page_task_queue::RendererPageRenderingUpdateTaskId,
    v8_execution_watchdog::V8ExecutionWatchdog,
};

enum PreAnimationPhase {
    Queued(RenderingEventPhase),
    Resize,
    Media,
}

impl ScriptVm {
    pub(super) fn run_pre_animation_phases(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        if !unsafe { &*host_ptr }.has_environment_notifications()
            && !unsafe { &*host_ptr }.has_rendering_events()
        {
            return Ok(false);
        }
        V8ExecutionWatchdog::with_lifecycle_budget(scope, "pre-animation lifecycle", |scope| {
            Self::dispatch_pre_animation_phases(scope, host_ptr, id, root)
        })
    }

    fn dispatch_pre_animation_phases(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Result<bool> {
        let mut invoked = false;
        // Follow the corresponding Blink PageAnimator/HTML phases.
        // Take each Document's batch only when entering that phase: a parent
        // callback can publish a new child viewport before the child's turn.
        for phase in [
            PreAnimationPhase::Queued(RenderingEventPhase::Autofocus),
            PreAnimationPhase::Resize,
            PreAnimationPhase::Queued(RenderingEventPhase::Scroll),
            PreAnimationPhase::Media,
            PreAnimationPhase::Queued(RenderingEventPhase::Animation),
            PreAnimationPhase::Queued(RenderingEventPhase::Fullscreen),
        ] {
            let mut index = 0;
            while let Some(target) = unsafe { &*host_ptr }.rendering_document(id, root, index) {
                let document_index = index;
                index += 1;
                if !unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
                    return Ok(invoked);
                }
                if let PreAnimationPhase::Queued(kind) = phase {
                    let mut events = unsafe { &*host_ptr }
                        .take_rendering_events(target, kind)
                        .into_iter();
                    while let Some(event) = events.next() {
                        if !unsafe { &*host_ptr }.rendering_opportunity_is_current(id, root) {
                            return Ok(invoked);
                        }
                        invoked |= unsafe { &mut *host_ptr }
                            .dispatch_rendering_event(scope, host_ptr, event);
                        if let Err(error) = Self::ensure_rendering_dispatch_active(scope) {
                            unsafe { &*host_ptr }.restore_rendering_events(events.collect());
                            return Err(error);
                        }
                    }
                    continue;
                }
                if matches!(phase, PreAnimationPhase::Media) {
                    invoked |=
                        context_bootstrap::dispatch_media_query_events(scope, host_ptr, || {
                            let host = unsafe { &*host_ptr };
                            if !host.rendering_opportunity_is_current(id, root) {
                                return None;
                            }
                            // Only document.open can transfer the running batch;
                            // navigation/detachment cannot select a new Document.
                            host.rendering_document(id, root, document_index)
                        })?;
                    continue;
                }
                let Some(binding) = environment_binding(scope, host_ptr, target) else {
                    continue;
                };
                if matches!(phase, PreAnimationPhase::Resize) {
                    let Some(mut pending) = unsafe { &*host_ptr }.take_resize_notification(target)
                    else {
                        continue;
                    };
                    let result = binding
                        .with_current_scope(scope, host_ptr, |scope, _| -> Result<bool> {
                            let global = scope.get_current_context().global(scope);
                            if pending.window_resize {
                                pending.window_resize = false;
                                let event_target = match target.dispatch_scope() {
                                    OwnerDispatchScope::Child(frame) => unsafe { &*host_ptr }
                                        .current_child_window_event_target(frame)
                                        .map(EventTargetHandle::ChildWindow),
                                    OwnerDispatchScope::LightweightPopup(id) => {
                                        unsafe { &*host_ptr }
                                            .current_popup_window_event_target(id)
                                            .map(EventTargetHandle::PopupWindow)
                                    }
                                    OwnerDispatchScope::Top => Some(EventTargetHandle::Window),
                                };
                                if let Some(event_target) = event_target {
                                    let event = crate::host::create_host_event(
                                        scope,
                                        "resize",
                                        global.into(),
                                        global.into(),
                                        false,
                                        false,
                                    )
                                    .map_err(anyhow::Error::msg)?;
                                    let _ = unsafe { &mut *host_ptr }
                                        .dispatch_public_event_best_effort(
                                            scope,
                                            host_ptr,
                                            event_target,
                                            event,
                                            "window resize",
                                        );
                                    Self::ensure_rendering_dispatch_active(scope)?;
                                }
                            }
                            if pending.visual_resize {
                                // A window listener (or its microtasks) may have opened
                                // the same Document. Only that transaction can update
                                // this slot in the running opportunity.
                                let Some(current) = unsafe { &*host_ptr }
                                    .rendering_document(id, root, document_index)
                                    .filter(|target| {
                                        environment_target_is_current(host_ptr, *target)
                                    })
                                else {
                                    return Ok(true);
                                };
                                pending.target = current;
                                pending.visual_resize = false;
                                context_bootstrap::dispatch_window_visual_viewport_event(
                                    scope, global, "resize",
                                );
                                Self::ensure_rendering_dispatch_active(scope)?;
                            }
                            if pending.responsive_images {
                                pending.responsive_images = false;
                                if let Some(document) =
                                    unsafe { &*host_ptr }.input_document_for_owner(target)
                                {
                                    crate::native_bridge::element::queue_responsive_image_updates(
                                        scope, host_ptr, document,
                                    );
                                }
                            }
                            Ok(true)
                        })
                        .unwrap_or(Ok(false));
                    if result.is_err() {
                        unsafe { &*host_ptr }.restore_resize_notification(pending);
                    }
                    invoked |= result?;
                }
            }
        }
        Ok(invoked)
    }
}

fn environment_target_is_current(
    host_ptr: *mut PageScriptHost,
    target: WindowDocumentTaskTarget,
) -> bool {
    unsafe { &*host_ptr }.window_document_owner_is_current_for_dispatch_scope(
        target.owner(),
        target.dispatch_scope(),
    )
}

fn environment_binding(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    target: WindowDocumentTaskTarget,
) -> Option<WindowExecutionContextBinding> {
    let host = unsafe { &*host_ptr };
    if !environment_target_is_current(host_ptr, target) {
        return None;
    }
    host.current_window_execution_context_owner(target.dispatch_scope())
        .and_then(|owner| {
            host.clone_window_execution_context_binding(scope, owner, target.dispatch_scope())
        })
}
