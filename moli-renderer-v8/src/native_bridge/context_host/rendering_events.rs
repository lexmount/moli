use super::{PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    page_task_queue::RenderingUpdateTarget,
};
use std::time::Instant;

/// Phase order is independent of task admission and layout policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RenderingEventPhase {
    Autofocus,
    Scroll,
    Animation,
    Fullscreen,
}

impl RenderingEventPhase {
    fn target(
        self,
        host: &PageScriptHost,
        target: WindowDocumentTaskTarget,
    ) -> Option<RenderingUpdateTarget> {
        match self {
            Self::Scroll | Self::Fullscreen => host.rendering_document_target(target),
            Self::Autofocus | Self::Animation => Some(RenderingUpdateTarget::Generation(target)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RenderingEvent {
    #[cfg(feature = "molio")]
    VisualViewportScroll,
    DocumentScroll {
        end: bool,
    },
    ElementScroll {
        element: DomHandle,
        end: bool,
    },
    PostParseAutofocus,
    Animation {
        style_changed: bool,
        deadline: Option<Instant>,
    },
    FullscreenError(DomHandle),
}

impl RenderingEvent {
    fn phase(self) -> RenderingEventPhase {
        match self {
            #[cfg(feature = "molio")]
            Self::VisualViewportScroll => RenderingEventPhase::Scroll,
            Self::DocumentScroll { .. } | Self::ElementScroll { .. } => RenderingEventPhase::Scroll,
            Self::PostParseAutofocus => RenderingEventPhase::Autofocus,
            Self::Animation { .. } => RenderingEventPhase::Animation,
            Self::FullscreenError(_) => RenderingEventPhase::Fullscreen,
        }
    }
}

/// Ordered, deduplicated entries. Each phase freezes its own batch on entry.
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
    fn coalesce(&mut self, other: &Self) -> bool {
        if self.target != other.target {
            return false;
        }
        match (&mut self.payload, other.payload) {
            (
                RenderingEvent::Animation {
                    style_changed,
                    deadline,
                },
                RenderingEvent::Animation {
                    style_changed: changed,
                    deadline: next,
                },
            ) => {
                *style_changed |= changed;
                *deadline = (*deadline).min(next);
                true
            }
            (payload, other) => *payload == other,
        }
    }

    fn deadline(&self) -> Option<Instant> {
        match self.payload {
            RenderingEvent::Animation { deadline, .. } => deadline,
            _ => None,
        }
    }

    /// Resolve at delivery, including between callbacks in a claimed batch.
    fn resolve(&self, host: &PageScriptHost) -> Option<WindowDocumentTaskTarget> {
        let current = host
            .current_window_document_task_target_for_dispatch_scope(self.target.dispatch_scope())?;
        (self.payload.phase().target(host, current)? == self.target).then_some(current)
    }
}

impl RenderingEvents {
    /// Only queued events with a concrete target need to keep it alive.
    /// Animation targets are owned by the animation service.
    pub(super) fn node_roots(&self) -> impl Iterator<Item = DomHandle> {
        self.pending.iter().filter_map(|event| match event.payload {
            RenderingEvent::ElementScroll { element, .. }
            | RenderingEvent::FullscreenError(element) => Some(element),
            #[cfg(feature = "molio")]
            RenderingEvent::VisualViewportScroll => None,
            RenderingEvent::DocumentScroll { .. }
            | RenderingEvent::PostParseAutofocus
            | RenderingEvent::Animation { .. } => None,
        })
    }

    fn queue(&mut self, event: PreparedRenderingEvent) {
        if !self.pending.iter_mut().any(|entry| entry.coalesce(&event)) {
            self.pending.push(event);
        }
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
        phase: RenderingEventPhase,
        now: Instant,
    ) -> Vec<PreparedRenderingEvent> {
        self.pending
            .extract_if(.., |event| {
                event.target == target
                    && event.payload.phase() == phase
                    && event.deadline().is_none_or(|deadline| deadline <= now)
            })
            .collect()
    }

    fn restore(&mut self, uncalled: Vec<PreparedRenderingEvent>) {
        for mut event in uncalled.into_iter().rev() {
            // The older uncalled entry takes precedence over work enqueued
            // during dispatch, including a new copy of the same event.
            if let Some(index) = self
                .pending
                .iter()
                .position(|pending| event.coalesce(pending))
            {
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
    pub(super) fn queue_rendering_events(
        &self,
        target: WindowDocumentTaskTarget,
        payloads: &[RenderingEvent],
    ) -> bool {
        let Some(first) = payloads.first() else {
            return false;
        };
        let phase = first.phase();
        debug_assert!(payloads.iter().all(|event| event.phase() == phase));
        let Some(target) = phase.target(self, target) else {
            return false;
        };
        let state = &self.rendering;
        if !self.page_rendering_update_sender().is_open() {
            state.rendering_events.borrow_mut().clear();
            return false;
        }
        state.rendering_events.borrow_mut().extend(target, payloads);
        self.refresh_rendering_opportunity();
        true
    }

    pub(super) fn rendering_event_deadline(&self) -> Option<Instant> {
        self.rendering
            .rendering_events
            .borrow()
            .pending
            .iter()
            .filter(|event| event.resolve(self).is_some())
            .filter_map(PreparedRenderingEvent::deadline)
            .min()
    }

    pub(crate) fn has_rendering_events(&self) -> bool {
        self.rendering
            .rendering_events
            .borrow()
            .pending
            .iter()
            .any(|event| {
                event
                    .deadline()
                    .is_none_or(|deadline| deadline <= self.animation_time())
                    && event.resolve(self).is_some()
            })
    }

    pub(crate) fn take_rendering_events(
        &self,
        target: WindowDocumentTaskTarget,
        phase: RenderingEventPhase,
    ) -> Vec<PreparedRenderingEvent> {
        let state = &self.rendering;
        let Some(target) = phase.target(self, target) else {
            return Vec::new();
        };
        // Like Blink's ScriptedAnimationController::DispatchEvents, remove
        // the entire filtered batch before any callback can enqueue more.
        state
            .rendering_events
            .borrow_mut()
            .take(target, phase, self.animation_time())
    }

    pub(crate) fn restore_rendering_events(&self, mut uncalled: Vec<PreparedRenderingEvent>) {
        let state = &self.rendering;
        if !self.page_rendering_update_sender().is_open() {
            return;
        }
        uncalled.retain(|event| event.resolve(self).is_some());
        state.rendering_events.borrow_mut().restore(uncalled);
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
            #[cfg(feature = "molio")]
            RenderingEvent::VisualViewportScroll => {
                let window = resolved.context.global(scope);
                crate::context_bootstrap::dispatch_window_visual_viewport_event(
                    scope, window, "scroll",
                )
            }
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
            RenderingEvent::Animation { style_changed, .. } => {
                let dispatched = super::super::animation::service::dispatch_animation_update(
                    scope,
                    host_ptr,
                    document,
                    target.owner(),
                    style_changed,
                );
                // Keep timeline boundaries on the same Page frame source as
                // scroll and rAF. A reentrant style change takes precedence.
                if self.window_document_owner_is_current_for_dispatch_scope(
                    target.owner(),
                    target.dispatch_scope(),
                ) && let Some(deadline) = self
                    .animation_service()
                    .next_deadline(target.owner(), self.animation_time())
                {
                    self.queue_rendering_events(
                        target,
                        &[RenderingEvent::Animation {
                            style_changed: false,
                            deadline: Some(deadline),
                        }],
                    );
                }
                dispatched
            }
        };
        target.dispatch_scope().restore(scope, previous_scope);
        dispatched
    }

    pub(super) fn prune_rendering_events(&self) {
        let state = &self.rendering;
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
    fn pending_element_events_release_their_roots_as_each_phase_runs() {
        let document = RenderingUpdateTarget::document_for_test(3);
        let element = DomHandle::new(4);
        let fullscreen = DomHandle::new(5);
        let mut events = RenderingEvents::default();
        events.extend(
            document,
            &[
                RenderingEvent::DocumentScroll { end: false },
                RenderingEvent::ElementScroll {
                    element,
                    end: false,
                },
                RenderingEvent::FullscreenError(fullscreen),
            ],
        );
        assert!(events.node_roots().eq([element, fullscreen]));
        events.take(document, RenderingEventPhase::Scroll, Instant::now());
        assert!(events.node_roots().eq([fullscreen]));
        events.take(document, RenderingEventPhase::Fullscreen, Instant::now());
        assert!(events.node_roots().next().is_none());
    }

    #[test]
    fn rendering_restores_uncalled_events_ahead_of_reentrant_work() {
        let document = RenderingUpdateTarget::document_for_test(3);
        let other_document = RenderingUpdateTarget::document_for_test(4);
        let phase = RenderingEventPhase::Scroll;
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

        let batch = events.take(document, phase, Instant::now());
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
            payloads(&events.take(document, phase, Instant::now())),
            [uncalled, next_uncalled, reentrant]
        );
        assert_eq!(
            payloads(&events.take(other_document, phase, Instant::now())),
            [first]
        );
    }
}
