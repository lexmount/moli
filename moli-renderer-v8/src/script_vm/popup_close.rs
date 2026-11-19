use anyhow::Result;

use super::ScriptVm;
use crate::{
    context_bootstrap::{
        NavigationCancellationReason, inform_about_canceled_navigation_for_window,
    },
    native_bridge::OwnerDispatchScope,
    page_task_queue::RendererPagePopupCloseOwner,
    runtime::{AuthorizedCurrentPagePopupClose, RendererDocumentToken},
    v8_execution_watchdog::{
        SCRIPT_TURN_WATCHDOG_TIMEOUT, V8ExecutionWatchdog, V8ExecutionWatchdogKind,
        V8ExecutionWatchdogOutcome,
    },
};

impl ScriptVm {
    pub(crate) fn cancel_closed_main_window_navigation(&mut self) -> Result<()> {
        if self.current_main_world().is_none()
            || !self._context_host.borrow().browsing_context_is_closed()
        {
            return Ok(());
        }
        self.with_default_context_scope(|scope, host_ptr| {
            let watchdog = V8ExecutionWatchdog::arm(
                V8ExecutionWatchdogKind::LifecycleEvent,
                scope.thread_safe_handle(),
                SCRIPT_TURN_WATCHDOG_TIMEOUT,
            );
            let window = scope.get_current_context().global(scope);
            // Closing from pagehide/unload must not settle the outgoing
            // Document's Navigation API promises after its unload has begun.
            if !unsafe { &*host_ptr }.main_document_unload_has_started() {
                inform_about_canceled_navigation_for_window(
                    scope,
                    window,
                    NavigationCancellationReason::WindowClose,
                );
            }
            crate::native_bridge::PageScriptHost::dispatch_main_document_unload_for_navigation_commit(
                scope, host_ptr, None,
            );
            let timeout = watchdog.timeout();
            if watchdog.disarm() == V8ExecutionWatchdogOutcome::TimedOut {
                anyhow::bail!("Window close lifecycle exceeded {timeout:?} and was terminated");
            }
            Ok(())
        })
    }

    pub(crate) fn current_popup_close_owner(
        &self,
        expected: RendererPagePopupCloseOwner,
        root_document: RendererDocumentToken,
    ) -> Option<RendererPagePopupCloseOwner> {
        let host = self._context_host.borrow();
        let popup_id = expected.popup_id();
        // A Page's top-level browsing context retains its identity across a
        // Document replacement. Lightweight popups use the root namespace.
        (host
            .auxiliary_window()
            .is_some_and(|window| window.id() == popup_id && window.is_closing())
            || (expected.root_document() == root_document
                && host.lightweight_popup_is_closing(popup_id)))
        .then_some(expected)
    }

    pub(crate) fn apply_current_popup_close_body(
        &mut self,
        authorization: AuthorizedCurrentPagePopupClose,
    ) -> Result<()> {
        let popup_id = authorization.into_task().owner().popup_id();
        {
            let mut host = self._context_host.borrow_mut();
            if let Some(window) = host
                .auxiliary_window()
                .filter(|window| window.id() == popup_id)
            {
                host.request_auxiliary_window_close(window);
                return Ok(());
            }
        }
        self.with_default_context_scope(|scope, host_ptr| {
            // A popup can outlive its opener's realm registration. Restore
            // only its scoped alias from the retained popup Window.
            unsafe { &mut *host_ptr }.ensure_lightweight_popup_execution_context(scope, popup_id);
            let host = unsafe { &*host_ptr };
            let dispatch_scope = OwnerDispatchScope::LightweightPopup(popup_id);
            let binding = host
                .current_window_execution_context_owner(dispatch_scope)
                .and_then(|owner| {
                    host.clone_window_execution_context_binding(scope, owner, dispatch_scope)
                });
            let window = host
                .lightweight_popup_window(scope, popup_id)
                .map(|window| v8::Global::new(scope, window));
            // Closing keeps the LocalWindow alive until this task retires it.
            // Abort in its exact owner scope before removing event callbacks:
            // cancellation listeners can reenter the host or open other popups.
            if let (Some(binding), Some(window)) = (binding, window) {
                binding.with_current_scope(scope, host_ptr, |scope, _| {
                    let window = v8::Local::new(scope, &window);
                    inform_about_canceled_navigation_for_window(
                        scope,
                        window,
                        NavigationCancellationReason::WindowClose,
                    );
                    unsafe { &mut *host_ptr }
                        .dispatch_lightweight_popup_document_unload(scope, popup_id, None);
                });
            }
            assert!(
                unsafe { &mut *host_ptr }
                    .definitely_close_lightweight_popup_browsing_context(scope, popup_id),
                "authorized popup close task must retain its closing browsing context"
            );
            Ok(())
        })
    }
}
