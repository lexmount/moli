use super::*;
use crate::event_type::{EventType, EventTypeKey};
use moli_webapi::events::state::EventState;

/// Native dispatch inputs, captured before selecting a JavaScript realm. The
/// event's wrappers are created only when its path has an actual observer.
pub(crate) struct NativeEventDispatch {
    event_type: EventType,
    target: EventTargetHandle,
    original_target: EventTargetHandle,
    path: Vec<EventTargetHandle>,
    bubbles: bool,
    cancelable: bool,
}

impl NativeEventDispatch {
    pub(crate) fn event_type(&self) -> &str {
        self.event_type.as_str_lossy()
    }
}

impl DocumentRuntime {
    /// Body and frameset content attributes address the main Window, rather
    /// than the element's own EventTarget. Keep the decision shared by handler
    /// registration, source lookup, and attribute invalidation.
    pub(crate) fn event_handler_attribute_target(
        &self,
        handle: DomHandle,
        attribute: &str,
    ) -> EventTargetHandle {
        if attribute
            .strip_prefix("on")
            .is_some_and(native_bridge::element::body_or_frameset_reflects_window_event_type)
            && self.dom_host.owner_document_handle(handle) == Some(self.document_handle())
            && self.dom_host.node(handle).is_some_and(|node| {
                node.is_html_element_named("body") || node.is_html_element_named("frameset")
            })
        {
            EventTargetHandle::Window
        } else {
            EventTargetHandle::Node(handle)
        }
    }

    pub(crate) fn prepare_native_event_dispatch(
        &self,
        target: EventTargetHandle,
        original_target: EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> NativeEventDispatch {
        let (bubbles, cancelable) = host_event_defaults(event_type);
        NativeEventDispatch {
            event_type: event_type.to_event_type(),
            target,
            original_target,
            path: self.build_propagation_path(target, false),
            bubbles,
            cancelable,
        }
    }

    pub(crate) fn native_event_has_observers(&self, event: &NativeEventDispatch) -> bool {
        self.event_path_has_observers(&event.path, &event.event_type, event.bubbles)
    }

    pub(super) fn event_path_has_observers(
        &self,
        path: &[EventTargetHandle],
        event_type: &(impl EventTypeKey + ?Sized),
        bubbles: bool,
    ) -> bool {
        path.iter().enumerate().any(|(index, &target)| {
            let include_bubbling = index == 0 || bubbles;
            // Popup Window listeners live outside the host registry.
            matches!(target, EventTargetHandle::PopupWindow(_))
                || self
                    .events
                    .has_listener_in_dispatch_path(target, event_type, include_bubbling)
                || (include_bubbling
                    && !self.events.contains_target(target)
                    && self
                        .event_handler_content_attribute_node(target, event_type)
                        .is_some())
        })
    }

    /// Inline source remains in the live DOM until it is actually needed.
    pub(crate) fn event_handler_content_attribute_node(
        &self,
        target: EventTargetHandle,
        event_type: &(impl EventTypeKey + ?Sized),
    ) -> Option<DomHandle> {
        let attribute =
            native_bridge::element::event_handler_content_attribute_name(event_type.as_str()?)?;
        let handle = match target {
            EventTargetHandle::Node(node) => node,
            EventTargetHandle::Window => {
                if !attribute.strip_prefix("on").is_some_and(
                    native_bridge::element::body_or_frameset_reflects_window_event_type,
                ) {
                    return None;
                }
                self.dom_host
                    .dom()
                    .node(self.document_handle())?
                    .as_document()?
                    .body_or_frameset_handle(self.dom_host.dom(), self.document_handle())?
            }
            EventTargetHandle::ChildWindow(_) | EventTargetHandle::PopupWindow(_) => return None,
        };
        if self.event_handler_attribute_target(handle, &attribute) != target {
            return None;
        }
        let element = self.dom_host.node(handle)?.as_element()?;
        if matches!(target, EventTargetHandle::Node(_))
            && (element.is_html_element("body") || element.is_html_element("frameset"))
            && attribute
                .strip_prefix("on")
                .is_some_and(native_bridge::element::body_or_frameset_reflects_window_event_type)
        {
            return None;
        }
        element.has_attribute_ns("", &attribute).then_some(handle)
    }

    pub(crate) fn dispatch_native_event_in_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        event: NativeEventDispatch,
    ) -> std::result::Result<(), String> {
        let wrapper = if event.target == EventTargetHandle::Window
            && matches!(event.event_type.as_str(), Some("pageshow" | "pagehide"))
        {
            context_bootstrap::construct_original_page_transition_event(
                scope,
                event.event_type.as_str().expect("page transition name"),
                false,
            )
            .ok_or_else(|| format!("failed to construct native {} event", event.event_type))?
        } else {
            let target = event_target_value(scope, host_ptr, event.target)?;
            create_host_event(
                scope,
                &event.event_type,
                target,
                target,
                event.bubbles,
                event.cancelable,
            )?
        };
        let state = EventState::new(scope, wrapper);
        EventPath {
            dispatch_target: event.target,
            original_target: event.original_target,
            targets: &event.path,
            light_tree: None,
        }
        .dispatch(scope, host_ptr, state, Some(&event.event_type))
        .map(|_| ())
    }
}
