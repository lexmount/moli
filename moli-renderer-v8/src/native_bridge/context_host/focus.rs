use super::{PageScriptHost, PendingWindowMessageEndpoint};
use crate::document_runtime::{DomHandle, EventTargetHandle};
use crate::native_bridge::element::construct_focus_event;

impl PageScriptHost {
    pub(crate) fn document_has_focus(&self, document: DomHandle) -> bool {
        if !self.document_activity().focused || !self.document_is_fully_active(document) {
            return false;
        }
        let container = match self.window_endpoint_for_document(document) {
            Some(PendingWindowMessageEndpoint::TopWindow)
            | Some(PendingWindowMessageEndpoint::LightweightPopup(_)) => return true,
            Some(PendingWindowMessageEndpoint::ChildWindow(container)) => container,
            None => return false,
        };
        self.focus_is_in_frame(container)
    }

    pub(crate) fn focus_is_in_frame(&self, frame: DomHandle) -> bool {
        let Some(focused) = self.focused_frame_owner() else {
            return false;
        };
        focused == frame
            || self
                .dom_host()
                .owner_document_handle(focused)
                .is_some_and(|owner| {
                    self.child_browsing_context_host_is_ancestor_of_document(frame, owner)
                })
    }

    pub(crate) fn focused_frame_owner(&self) -> Option<DomHandle> {
        let PendingWindowMessageEndpoint::ChildWindow(handle) = self.focused_window else {
            return None;
        };
        (self.dom_host().is_connected(handle)
            && self
                .dom_host()
                .owner_document_handle(handle)
                .is_some_and(|document| self.document_is_fully_active(document)))
        .then_some(handle)
    }

    pub(crate) fn window_endpoint_for_focus_target(
        &self,
        handle: DomHandle,
    ) -> Option<PendingWindowMessageEndpoint> {
        let dom = self.dom_host();
        if dom.is_html_element_named(handle, "iframe") || dom.is_html_element_named(handle, "frame")
        {
            Some(PendingWindowMessageEndpoint::ChildWindow(handle))
        } else {
            self.window_endpoint_for_document(dom.owner_document_handle(handle)?)
        }
    }

    pub(crate) fn is_focused_window(&self, window: PendingWindowMessageEndpoint) -> bool {
        self.focused_window == window
    }

    pub(crate) fn focused_window_endpoint(&self) -> PendingWindowMessageEndpoint {
        self.focused_window
    }

    pub(crate) fn focus_window(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut Self,
        next: PendingWindowMessageEndpoint,
    ) -> bool {
        let runtime = unsafe { &mut *runtime_ptr };
        let previous = if runtime.focused_window == next {
            None
        } else {
            let previous = std::mem::replace(&mut runtime.focused_window, next);
            // A blur listener can redirect focus before the selected Window
            // has had its own focus event.
            std::mem::replace(&mut runtime.focused_window_notified, false).then_some(previous)
        };
        if let Some(previous) = previous {
            Self::dispatch_window_focus_event(scope, runtime_ptr, previous, "blur");
        }
        let runtime = unsafe { &mut *runtime_ptr };
        let dispatch_focus = runtime.is_focused_window(next)
            && !std::mem::replace(&mut runtime.focused_window_notified, true);
        if dispatch_focus {
            Self::dispatch_window_focus_event(scope, runtime_ptr, next, "focus");
        }
        previous.is_some() || dispatch_focus
    }

    pub(crate) fn construct_window_focus_event<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        runtime_ptr: *mut Self,
        endpoint: PendingWindowMessageEndpoint,
        event_type: &str,
        related_target: Option<v8::Local<'s, v8::Value>>,
        bubbles: bool,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let runtime = unsafe { &mut *runtime_ptr };
        match endpoint {
            PendingWindowMessageEndpoint::ChildWindow(child) => {
                runtime
                    .ensure_prebootstrapped_child_default_context(scope, child)
                    .ok()?;
            }
            PendingWindowMessageEndpoint::LightweightPopup(popup) => {
                runtime
                    .ensure_lightweight_popup_execution_context(scope, popup)
                    .then_some(())?;
            }
            PendingWindowMessageEndpoint::TopWindow => {}
        }
        let dispatch_scope = endpoint.dispatch_scope();
        let owner = runtime.current_window_execution_context_owner(dispatch_scope)?;
        let (_, context) = runtime.window_execution_context(scope, owner, dispatch_scope)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        construct_focus_event(scope, event_type, related_target, bubbles)
    }

    fn dispatch_window_focus_event(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut Self,
        endpoint: PendingWindowMessageEndpoint,
        event_type: &str,
    ) {
        let Some(event) = Self::construct_window_focus_event(
            scope,
            runtime_ptr,
            endpoint,
            event_type,
            None,
            false,
        ) else {
            return;
        };
        let runtime = unsafe { &mut *runtime_ptr };
        match endpoint {
            PendingWindowMessageEndpoint::TopWindow => {
                let _ = runtime.dispatch_public_event_best_effort(
                    scope,
                    runtime_ptr,
                    EventTargetHandle::Window,
                    event,
                    "window focus event",
                );
            }
            PendingWindowMessageEndpoint::ChildWindow(handle) => {
                runtime.dispatch_child_window_event(scope, handle, event_type, event);
            }
            PendingWindowMessageEndpoint::LightweightPopup(popup_id) => {
                let _ = runtime
                    .dispatch_lightweight_popup_window_event(scope, popup_id, event_type, event);
            }
        }
    }

    /// Release the specified Window without dispatching events.
    pub(crate) fn clear_focused_window(
        &mut self,
        endpoint: PendingWindowMessageEndpoint,
        fallback_document: Option<DomHandle>,
    ) {
        if self.focused_window != endpoint {
            return;
        }
        self.focused_window = fallback_document
            .and_then(|document| self.window_endpoint_for_document(document))
            .unwrap_or(PendingWindowMessageEndpoint::TopWindow);
        self.focused_window_notified = true;
    }

    pub(crate) fn window_endpoint_for_document(
        &self,
        document_handle: DomHandle,
    ) -> Option<PendingWindowMessageEndpoint> {
        if document_handle == self.document_handle() {
            return Some(PendingWindowMessageEndpoint::TopWindow);
        }
        if let Some(popup_id) = self.lightweight_popup_id_for_document_handle(document_handle) {
            return Some(PendingWindowMessageEndpoint::LightweightPopup(popup_id));
        }
        self.child_browsing_context_host_for_document_handle(document_handle)
            .map(PendingWindowMessageEndpoint::ChildWindow)
    }

    pub(crate) fn scroll_window_endpoint_to(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        endpoint: PendingWindowMessageEndpoint,
        x: f64,
        y: f64,
    ) {
        if matches!(endpoint, PendingWindowMessageEndpoint::LightweightPopup(_)) {
            return;
        }
        let dispatch_scope = endpoint.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let Some((_, context)) = self.window_execution_context(scope, owner, dispatch_scope) else {
            return;
        };
        let context = v8::Global::new(scope, context);
        let context = v8::Local::new(scope, &context);
        let target_scope = &mut v8::ContextScope::new(scope, context);
        crate::window_host::scroll_window_to(target_scope, self, x, y);
    }
}
