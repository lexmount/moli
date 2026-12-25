use super::{
    history_runtime::cancel_pending_precommit_history_traversal,
    navigation_callbacks::{
        cancel_active_intercepted_same_document_navigation,
        cancel_pending_precommit_same_document_navigation,
    },
    navigation_events::cancel_active_navigation_event,
    navigation_result::{
        cancel_active_cross_document_navigation,
        cancel_pending_same_document_navigation_finishes_including_reentrant,
    },
    navigation_window::{navigation_unload_event_active, window_navigation_for_holder},
};
use crate::native_bridge::{
    OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget,
    WindowExecutionContextBinding,
};
use crate::util::{get_private_value, set_private_value};

const WINDOW_STOP_ACTIVE_SLOT: &str = "__lmWindowStopActive";

pub(super) fn window_navigation_is_stopping<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, window, WINDOW_STOP_ACTIVE_SLOT).is_some_and(|value| value.is_true())
}

struct WindowNavigationStop {
    target: WindowDocumentTaskTarget,
    binding: Option<WindowExecutionContextBinding>,
    window: Option<v8::Global<v8::Object>>,
    children: Vec<Self>,
}

impl WindowNavigationStop {
    fn capture_children(
        scope: &mut v8::PinScope<'_, '_>,
        host: &PageScriptHost,
        document: crate::document_runtime::DomHandle,
        seen: &mut std::collections::HashSet<crate::document_runtime::DomHandle>,
    ) -> Vec<Self> {
        if !seen.insert(document) {
            return Vec::new();
        }
        host.child_browsing_context_direct_frame_handles_for_document(document)
            .into_iter()
            .filter_map(|handle| {
                let dispatch_scope = OwnerDispatchScope::Child(handle);
                let target =
                    host.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
                let binding = host
                    .current_window_execution_context_owner(dispatch_scope)
                    .and_then(|owner| {
                        host.clone_window_execution_context_binding(scope, owner, dispatch_scope)
                    });
                let window = binding.as_ref().map(|binding| {
                    let context = binding.context(scope);
                    let window = context.global(scope);
                    v8::Global::new(scope, window)
                });
                let children = host
                    .child_browsing_context_document_handle(handle)
                    .map(|document| Self::capture_children(scope, host, document, seen))
                    .unwrap_or_default();
                Some(Self {
                    target,
                    binding,
                    window,
                    children,
                })
            })
            .collect()
    }

    fn stop(&self, scope: &mut v8::PinScope<'_, '_>, host_ptr: *mut PageScriptHost) {
        let (Some(binding), Some(window)) = (&self.binding, &self.window) else {
            // A pending child load need not have materialized a Window realm.
            // In that case only its captured Document generation may be stopped.
            if unsafe { &*host_ptr }.current_window_document_task_target_for_dispatch_scope(
                self.target.dispatch_scope(),
            ) == Some(self.target)
                && let (OwnerDispatchScope::Child(handle), WindowDocumentOwner::Frame(owner)) =
                    (self.target.dispatch_scope(), self.target.owner())
            {
                let host = unsafe { &mut *host_ptr };
                host.cancel_planned_form_navigation_to(self.target.dispatch_scope());
                host.cancel_pending_child_browsing_context_navigation(handle);
                if host.stop_current_child_document_loading(handle, owner) {
                    host.dispatch_stopped_child_document_readiness(scope, handle, owner);
                }
            }
            return;
        };
        binding.with_current_scope(scope, host_ptr, |scope, _| {
            let window = v8::Local::new(scope, window);
            if navigation_unload_event_active(scope, window)
                || window_navigation_is_stopping(scope, window)
            {
                return;
            }
            unsafe { &mut *host_ptr }
                .cancel_planned_form_navigation_to(self.target.dispatch_scope());
            // Keep ancestors guarded while stopping children: an abort listener
            // may synchronously call stop() on this Window again.
            set_private_value(
                scope,
                window,
                WINDOW_STOP_ACTIVE_SLOT,
                v8::Boolean::new(scope, true).into(),
            );
            for child in &self.children {
                child.stop(scope, host_ptr);
            }
            let mut stopped_child = None;
            // document.open() can replace Document task ownership without
            // replacing this Window. A genuinely retired LocalWindow must not
            // cancel a new Window installed behind the same frame handle.
            if binding.is_current(unsafe { &*host_ptr }) {
                unsafe { &mut *host_ptr }
                    .abort_window_fetches_and_xhrs_for_document(scope, self.target.owner());
                if let (OwnerDispatchScope::Child(handle), WindowDocumentOwner::Frame(owner)) =
                    (self.target.dispatch_scope(), self.target.owner())
                    && unsafe { &mut *host_ptr }.stop_current_child_document_loading(handle, owner)
                {
                    stopped_child = Some((handle, owner));
                }
                stop_navigation_for_window(scope, window);
            }
            set_private_value(
                scope,
                window,
                WINDOW_STOP_ACTIVE_SLOT,
                v8::Boolean::new(scope, false).into(),
            );
            if let Some((handle, owner)) = stopped_child {
                unsafe { &mut *host_ptr }
                    .dispatch_stopped_child_document_readiness(scope, handle, owner);
            }
        });
    }
}

pub(crate) fn stop_navigation_for_window_and_descendants<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    binding: WindowExecutionContextBinding,
) {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, window) else {
        return;
    };
    let host = unsafe { &*host_ptr };
    let dispatch_scope = binding.dispatch_scope();
    let Some(target) = host.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
    else {
        return;
    };
    let document = match dispatch_scope {
        OwnerDispatchScope::Top => Some(host.document_handle()),
        OwnerDispatchScope::Child(handle) => host.child_browsing_context_document_handle(handle),
        OwnerDispatchScope::LightweightPopup(id) => host.lightweight_popup_document_handle(id),
    };
    // Snapshot native children before any author callback. Shadow-tree frames
    // participate even though they are absent from the public Window.frames.
    let children = document
        .map(|document| {
            WindowNavigationStop::capture_children(
                scope,
                host,
                document,
                &mut std::collections::HashSet::new(),
            )
        })
        .unwrap_or_default();
    let stop = WindowNavigationStop {
        target,
        binding: Some(binding),
        window: Some(v8::Global::new(scope, window)),
        children,
    };
    stop.stop(scope, host_ptr);
}

fn stop_navigation_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) {
    if navigation_unload_event_active(scope, window) {
        return;
    }
    inform_about_canceled_navigation_for_window(
        scope,
        window,
        NavigationCancellationReason::WindowStop,
    );
}

pub(crate) enum NavigationCancellationReason {
    WindowStop,
    WindowClose,
    /// Native retirement has already invalidated and extracted traversal
    /// admissions; their JS settlement belongs to the owning ScriptVm.
    LocalWindowRetirement,
}

/// Deliver the pending interception's abort and navigateerror while the frame
/// is still in its tree. Window retirement settles the other navigation work.
pub(crate) fn cancel_interception_before_frame_removal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> bool {
    crate::util::get_private_object(scope, window, super::WINDOW_NAVIGATION_SLOT).is_some_and(
        |navigation| cancel_active_intercepted_same_document_navigation(scope, navigation),
    )
}

pub(crate) fn inform_about_canceled_navigation_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    reason: NavigationCancellationReason,
) {
    let Some(navigation) = window_navigation_for_holder(scope, window) else {
        return;
    };
    let _ = cancel_active_navigation_event(scope, navigation);
    cancel_active_intercepted_same_document_navigation(scope, navigation);
    cancel_active_cross_document_navigation(scope, navigation, None);
    if matches!(
        reason,
        NavigationCancellationReason::WindowStop | NavigationCancellationReason::WindowClose
    ) {
        cancel_pending_precommit_history_traversal(scope, navigation);
    }
    cancel_pending_precommit_same_document_navigation(scope, navigation);
    cancel_pending_same_document_navigation_finishes_including_reentrant(scope, navigation);
    clear_pending_cross_document_navigation_for_window(
        scope,
        window,
        matches!(reason, NavigationCancellationReason::WindowStop),
    );
}

pub(super) fn clear_pending_cross_document_navigation_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    preserve_child_traversal: bool,
) {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, window) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    // A removal callback may have installed a new Window for this frame.
    // Settle the captured old Navigation, but cancel native work only while
    // this Window's execution context still owns the frame.
    let Some(dispatch_scope) =
        super::window_accessors::window_current_dispatch_scope(scope, window, host)
    else {
        return;
    };
    let is_stopping = window_navigation_is_stopping(scope, window);
    let preserve_traversal = match dispatch_scope {
        OwnerDispatchScope::Child(handle) => {
            (preserve_child_traversal || is_stopping)
                && host.child_browsing_context_has_pending_cross_document_traversal(handle)
        }
        OwnerDispatchScope::LightweightPopup(popup_id) => {
            is_stopping && host.lightweight_popup_has_pending_history_traversal(popup_id)
        }
        OwnerDispatchScope::Top => false,
    };
    if preserve_traversal {
        // stop() still aborts the Navigation API signal and method promises,
        // but cannot cancel the physical cross-document history traversal.
        return;
    }
    match dispatch_scope {
        crate::native_bridge::OwnerDispatchScope::Top => {
            host.cancel_pending_location_navigation();
        }
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            host.cancel_pending_child_browsing_context_navigation(handle);
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            host.cancel_pending_lightweight_popup_navigation(popup_id);
        }
    }
}
