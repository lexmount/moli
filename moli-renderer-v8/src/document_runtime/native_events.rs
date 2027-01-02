use super::*;
use moli_webapi::events::state::EventState;

/// Native dispatch inputs, captured before selecting a JavaScript realm. The
/// event's wrappers are created only when its path has an actual observer.
pub(crate) struct NativeEventDispatch<'event> {
    event_type: &'event str,
    target: EventTargetHandle,
    original_target: EventTargetHandle,
    path: Vec<EventTargetHandle>,
    bubbles: bool,
    cancelable: bool,
}

impl NativeEventDispatch<'_> {
    pub(crate) fn event_type(&self) -> &str {
        self.event_type
    }
}

impl DocumentRuntime {
    pub(crate) fn prepare_native_event_dispatch<'event>(
        &self,
        target: EventTargetHandle,
        original_target: EventTargetHandle,
        event_type: &'event str,
    ) -> NativeEventDispatch<'event> {
        let (bubbles, cancelable) = host_event_defaults(event_type);
        NativeEventDispatch {
            event_type,
            target,
            original_target,
            path: self.build_propagation_path(target, false),
            bubbles,
            cancelable,
        }
    }

    pub(crate) fn native_event_has_observers(&self, event: &NativeEventDispatch<'_>) -> bool {
        self.event_path_has_observers(&event.path, event.event_type, event.bubbles)
    }

    pub(super) fn event_path_has_observers(
        &self,
        path: &[EventTargetHandle],
        event_type: &str,
        bubbles: bool,
    ) -> bool {
        path.iter().enumerate().any(|(index, target)| {
            let include_bubbling = index == 0 || bubbles;
            self.events
                .has_listener_in_dispatch_path(*target, event_type, include_bubbling)
                || (include_bubbling
                    && !self.events.contains_target(*target)
                    && self.has_inline_event_source(*target, event_type))
        })
    }

    // Prebuilt documents can have source attributes before any runtime
    // access. This check must not allocate a wrapper or compile script.
    fn has_inline_event_source(&self, target: EventTargetHandle, event_type: &str) -> bool {
        let handle = match target {
            EventTargetHandle::Node(node) => node,
            EventTargetHandle::Window => {
                let Some(body) = self
                    .dom_host
                    .node(self.document_handle())
                    .and_then(|node| node.as_document())
                    .and_then(|document| {
                        document
                            .body_or_frameset_handle(self.dom_host.dom(), self.document_handle())
                    })
                else {
                    return false;
                };
                body
            }
            EventTargetHandle::ChildWindow(_) | EventTargetHandle::PopupWindow(_) => return false,
        };
        self.dom_host
            .node(handle)
            .and_then(|node| node.as_element())
            .is_some_and(|element| {
                element.attributes().iter().any(|attr| {
                    attr.namespace().is_empty()
                        && native_bridge::element::inline_handler_event_type(
                            element,
                            attr.local_name(),
                            target.is_window(),
                        ) == Some(event_type)
                })
            })
    }

    pub(crate) fn dispatch_native_event_in_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        event: NativeEventDispatch<'_>,
    ) -> std::result::Result<(), String> {
        let wrapper = if event.target == EventTargetHandle::Window {
            match event.event_type {
                "pageshow" | "pagehide" => {
                    context_bootstrap::construct_original_page_transition_event(
                        scope,
                        event.event_type,
                        false,
                    )
                }
                _ => context_bootstrap::construct_original_event(scope, event.event_type),
            }
            .ok_or_else(|| format!("failed to construct native {} event", event.event_type))?
        } else {
            let target = event_target_value(scope, host_ptr, event.target)?;
            create_host_event(
                scope,
                event.event_type,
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
        .dispatch(scope, host_ptr, state, Some(event.event_type))
        .map(|_| ())
    }
}
