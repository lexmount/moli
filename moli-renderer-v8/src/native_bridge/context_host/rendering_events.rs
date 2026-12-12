use super::{PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    page_task_queue::{RendererPageRenderingUpdateTaskKind, RenderingUpdateTarget},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RenderingEvent {
    DocumentScroll { end: bool },
    ElementScroll { element: DomHandle, end: bool },
    PostParseAutofocus,
    AnimationStartScan(EventTargetHandle),
    FullscreenError(DomHandle),
}

impl RenderingEvent {
    pub(super) fn kind(self) -> RendererPageRenderingUpdateTaskKind {
        use RendererPageRenderingUpdateTaskKind as Kind;
        match self {
            Self::DocumentScroll { .. } | Self::ElementScroll { .. } => Kind::DocumentScrollEvents,
            Self::PostParseAutofocus => Kind::PostParseAutofocus,
            Self::AnimationStartScan(_) => Kind::AnimationStartScan,
            Self::FullscreenError(_) => Kind::FullscreenEvents,
        }
    }
}

/// Ordered, deduplicated events. A frame stores all pending phases here.
/// An immediate rendering task owns just its batch until dispatch.
#[derive(Debug, Default, PartialEq)]
pub(super) struct RenderingEvents {
    pending: Vec<PreparedRenderingEvent>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct PreparedRenderingEvent {
    target: RenderingUpdateTarget,
    payload: RenderingEvent,
}

impl PreparedRenderingEvent {
    /// Resolve at delivery, including between callbacks in a claimed batch.
    fn resolve(&self, host: &PageScriptHost) -> Option<WindowDocumentTaskTarget> {
        let current = host
            .current_window_document_task_target_for_dispatch_scope(self.target.dispatch_scope())?;
        (host.rendering_update_target(current, self.payload.kind())? == self.target)
            .then_some(current)
    }
}

impl RenderingEvents {
    fn queue(&mut self, event: PreparedRenderingEvent) {
        if !self.pending.contains(&event) {
            self.pending.push(event);
        }
    }

    pub(super) fn shares_task_with(&self, event: RenderingEvent) -> bool {
        !matches!(event, RenderingEvent::AnimationStartScan(_))
            || self.pending.iter().any(|entry| entry.payload == event)
    }

    pub(super) fn extend(&mut self, target: RenderingUpdateTarget, payloads: &[RenderingEvent]) {
        for &payload in payloads {
            self.queue(PreparedRenderingEvent { target, payload });
        }
    }

    pub(super) fn retire(&mut self, host: &PageScriptHost, retired: WindowDocumentOwner) {
        let retired_document = retired
            .frame_document_owner()
            .and_then(|owner| host.frame_owner_store.document_identity(owner));
        self.pending.retain(|event| match event.target {
            RenderingUpdateTarget::Document { identity, .. } => Some(identity) != retired_document,
            RenderingUpdateTarget::Generation(target) => target.owner() != retired,
        });
    }

    fn take(
        &mut self,
        target: RenderingUpdateTarget,
        kind: RendererPageRenderingUpdateTaskKind,
    ) -> Vec<PreparedRenderingEvent> {
        self.pending
            .extract_if(.., |event| {
                event.target == target && event.payload.kind() == kind
            })
            .collect()
    }

    fn restore(&mut self, uncalled: Vec<PreparedRenderingEvent>) {
        for event in uncalled.into_iter().rev() {
            // The older uncalled entry takes precedence over work enqueued
            // during dispatch, including a new copy of the same event.
            if let Some(index) = self.pending.iter().position(|pending| pending == &event) {
                self.pending.remove(index);
            }
            self.pending.insert(0, event);
        }
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }
}

impl PageScriptHost {
    pub(super) fn queue_realtime_events(
        &self,
        target: RenderingUpdateTarget,
        payloads: &[RenderingEvent],
    ) -> bool {
        let Some(state) = &self.realtime_layout_state else {
            return false;
        };
        if !self.page_rendering_update_sender().is_open() {
            state.rendering_events.borrow_mut().clear();
            return false;
        }
        state.rendering_events.borrow_mut().extend(target, payloads);
        // The events are semantic demand. Only FrameLifecycle owns a Page
        // source entry, so the old immediate FIFO cannot deliver them twice.
        self.refresh_realtime_rendering_opportunity();
        true
    }

    pub(crate) fn has_realtime_rendering_events(&self) -> bool {
        self.realtime_layout_state.as_ref().is_some_and(|state| {
            state
                .rendering_events
                .borrow()
                .pending
                .iter()
                .any(|event| event.resolve(self).is_some())
        })
    }

    pub(crate) fn take_realtime_rendering_events(
        &self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
    ) -> Vec<PreparedRenderingEvent> {
        let Some(state) = &self.realtime_layout_state else {
            return Vec::new();
        };
        let Some(target) = self.rendering_update_target(target, kind) else {
            return Vec::new();
        };
        // Like Blink's ScriptedAnimationController::DispatchEvents, remove
        // the entire filtered batch before any callback can enqueue more.
        state.rendering_events.borrow_mut().take(target, kind)
    }

    pub(crate) fn restore_realtime_rendering_events(
        &self,
        mut uncalled: Vec<PreparedRenderingEvent>,
    ) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        if !self.page_rendering_update_sender().is_open() {
            return;
        }
        uncalled.retain(|event| event.resolve(self).is_some());
        state.rendering_events.borrow_mut().restore(uncalled);
    }

    pub(super) fn dispatch_rendering_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        events: RenderingEvents,
    ) -> bool {
        let mut dispatched = false;
        for event in events.pending {
            if crate::v8_execution_watchdog::V8ExecutionWatchdog::callback_dispatch_has_timed_out(
                scope,
            ) || scope.is_execution_terminating()
            {
                break;
            }
            dispatched |= self.dispatch_rendering_event(scope, host_ptr, event);
        }
        dispatched
    }

    pub(crate) fn dispatch_rendering_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        event: PreparedRenderingEvent,
    ) -> bool {
        let Some(target) = event.resolve(self) else {
            return false;
        };
        if crate::v8_execution_watchdog::V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
            || scope.is_execution_terminating()
        {
            return false;
        }
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let previous_scope = target.dispatch_scope().enter(scope);
        let document = resolved.document_handle;
        let scroll_name = |end| if end { "scrollend" } else { "scroll" };
        let dispatched = match event.payload {
            RenderingEvent::DocumentScroll { end } => {
                crate::window_host::dispatch_document_event_for_handle(
                    scope,
                    host_ptr,
                    document,
                    scroll_name(end),
                )
            }
            RenderingEvent::ElementScroll { element, end } => {
                super::super::element::construct_simple_event(
                    scope,
                    scroll_name(end),
                    false,
                    false,
                    false,
                )
                .is_some_and(|event| {
                    self.dispatch_public_event_best_effort(
                        scope,
                        host_ptr,
                        EventTargetHandle::Node(element),
                        event,
                        "element scroll",
                    )
                    .is_ok()
                })
            }
            RenderingEvent::FullscreenError(element) => {
                let target = if self.dom_host().is_connected(element)
                    && self.dom_host().owner_document_handle(element) == Some(document)
                {
                    element
                } else {
                    document
                };
                super::super::element::construct_simple_event(
                    scope,
                    "fullscreenerror",
                    true,
                    false,
                    true,
                )
                .is_some_and(|event| {
                    self.dispatch_public_event_best_effort(
                        scope,
                        host_ptr,
                        EventTargetHandle::Node(target),
                        event,
                        "fullscreen error event",
                    )
                    .is_ok()
                })
            }
            RenderingEvent::PostParseAutofocus => {
                super::super::element::process_post_parse_autofocus(scope, host_ptr)
            }
            RenderingEvent::AnimationStartScan(event_target) => {
                super::super::element::dispatch_animation_start_scan(
                    scope,
                    host_ptr,
                    document,
                    event_target,
                )
            }
        };
        target.dispatch_scope().restore(scope, previous_scope);
        dispatched
    }

    pub(super) fn prune_realtime_rendering_events(&self) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        state
            .rendering_events
            .borrow_mut()
            .pending
            .retain(|event| event.resolve(self).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_rendering_restores_uncalled_events_ahead_of_reentrant_work() {
        let document = RenderingUpdateTarget::document_for_test(3);
        let other_document = RenderingUpdateTarget::document_for_test(4);
        let kind = RendererPageRenderingUpdateTaskKind::DocumentScrollEvents;
        let event = |target, payload| PreparedRenderingEvent { target, payload };
        let first = RenderingEvent::DocumentScroll { end: false };
        let uncalled = RenderingEvent::DocumentScroll { end: true };
        let next_uncalled = RenderingEvent::ElementScroll {
            element: DomHandle::new(9),
            end: false,
        };
        let reentrant = RenderingEvent::ElementScroll {
            element: DomHandle::new(9),
            end: true,
        };
        let mut events = RenderingEvents::default();
        events.queue(event(document, first));
        events.queue(event(other_document, first));
        events.queue(event(document, uncalled));
        events.queue(event(document, next_uncalled));

        let batch = events.take(document, kind);
        let payloads = |entries: &[PreparedRenderingEvent]| {
            entries
                .iter()
                .map(|event| event.payload)
                .collect::<Vec<_>>()
        };
        assert_eq!(payloads(&batch), [first, uncalled, next_uncalled]);
        events.queue(event(document, reentrant));
        events.queue(event(document, uncalled));
        events.restore(batch.into_iter().skip(1).collect());

        assert_eq!(
            payloads(&events.take(document, kind)),
            [uncalled, next_uncalled, reentrant]
        );
        assert_eq!(payloads(&events.take(other_document, kind)), [first]);
    }
}
