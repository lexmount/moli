use super::{
    PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget,
    rendering_updates::PendingRenderingUpdatePayload,
};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    page_task_queue::RendererPageRenderingUpdateTaskKind,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RealtimeEventPayload {
    DocumentScroll { end: bool },
    ElementScroll { element: DomHandle, end: bool },
    PostParseAutofocus,
    AnimationTransitionScan { style_changed: bool },
}

impl RealtimeEventPayload {
    fn follows_document_open(self) -> bool {
        matches!(
            self,
            Self::DocumentScroll { .. } | Self::ElementScroll { .. }
        )
    }
}

/// FrameLifecycle owns the source turn. These entries retain their order
/// within that turn while callbacks enqueue work for a later opportunity.
#[derive(Default)]
pub(super) struct RealtimeRenderingEvents {
    pending: Vec<PreparedRealtimeRenderingEvent>,
}

/// An owned phase entry. No container borrow crosses dispatch.
#[derive(PartialEq)]
pub(crate) struct PreparedRealtimeRenderingEvent {
    target: WindowDocumentTaskTarget,
    kind: RendererPageRenderingUpdateTaskKind,
    payload: RealtimeEventPayload,
}

impl PreparedRealtimeRenderingEvent {
    pub(super) fn target(&self) -> WindowDocumentTaskTarget {
        self.target
    }

    fn coalesce(&mut self, other: &Self) -> bool {
        if self.target != other.target || self.kind != other.kind {
            return false;
        }
        match (&mut self.payload, other.payload) {
            (
                RealtimeEventPayload::AnimationTransitionScan { style_changed },
                RealtimeEventPayload::AnimationTransitionScan {
                    style_changed: other,
                },
            ) => {
                *style_changed |= other;
                true
            }
            (payload, other) => *payload == other,
        }
    }
}

impl RealtimeRenderingEvents {
    fn queue(&mut self, event: PreparedRealtimeRenderingEvent) {
        if !self
            .pending
            .iter_mut()
            .any(|pending| pending.coalesce(&event))
        {
            self.pending.push(event);
        }
    }

    fn take(
        &mut self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
    ) -> Vec<PreparedRealtimeRenderingEvent> {
        self.pending
            .extract_if(.., |event| event.target == target && event.kind == kind)
            .collect()
    }

    fn restore(
        &mut self,
        target: WindowDocumentTaskTarget,
        uncalled: Vec<PreparedRealtimeRenderingEvent>,
    ) {
        for mut event in uncalled.into_iter().rev() {
            if event.target != target && !event.payload.follows_document_open() {
                continue;
            }
            event.target = target;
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

    pub(super) fn retain(&mut self, keep: impl FnMut(&PreparedRealtimeRenderingEvent) -> bool) {
        self.pending.retain(keep);
    }
}

impl PageScriptHost {
    pub(super) fn queue_realtime_rendering_update(
        &self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
        payload: PendingRenderingUpdatePayload,
    ) -> bool {
        match payload {
            PendingRenderingUpdatePayload::DocumentScrollEvents => self.queue_realtime_events(
                target,
                kind,
                &[
                    RealtimeEventPayload::DocumentScroll { end: false },
                    RealtimeEventPayload::DocumentScroll { end: true },
                ],
            ),
            PendingRenderingUpdatePayload::PostParseAutofocus => self.queue_realtime_events(
                target,
                kind,
                &[RealtimeEventPayload::PostParseAutofocus],
            ),
            PendingRenderingUpdatePayload::AnimationTransitionScan
            | PendingRenderingUpdatePayload::AnimationTransitionDeadline => self
                .queue_realtime_events(
                    target,
                    kind,
                    &[RealtimeEventPayload::AnimationTransitionScan {
                        style_changed: matches!(
                            payload,
                            PendingRenderingUpdatePayload::AnimationTransitionScan
                        ),
                    }],
                ),
            _ => unreachable!("environment notifications have their own Realtime residence"),
        }
    }

    pub(crate) fn queue_realtime_element_scroll_events(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
    ) {
        if self.realtime_layout_state.is_none() {
            return;
        }
        let Some(target) = self.window_document_task_target_for_node(scope, element) else {
            return;
        };
        self.queue_realtime_events(
            target,
            RendererPageRenderingUpdateTaskKind::DocumentScrollEvents,
            &[
                RealtimeEventPayload::ElementScroll {
                    element,
                    end: false,
                },
                RealtimeEventPayload::ElementScroll { element, end: true },
            ],
        );
    }

    fn queue_realtime_events(
        &self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
        payloads: &[RealtimeEventPayload],
    ) -> bool {
        let Some(state) = &self.realtime_layout_state else {
            return false;
        };
        if !self.page_rendering_update_sender().is_open() {
            state.rendering_events.borrow_mut().clear();
            return false;
        }
        {
            let mut events = state.rendering_events.borrow_mut();
            for &payload in payloads {
                events.queue(PreparedRealtimeRenderingEvent {
                    target,
                    kind,
                    payload,
                });
            }
        }
        // The events are semantic demand. Only FrameLifecycle owns a Page
        // source entry, so the old immediate FIFO cannot deliver them twice.
        self.refresh_realtime_rendering_opportunity();
        true
    }

    pub(crate) fn has_realtime_rendering_events(&self) -> bool {
        self.realtime_layout_state.as_ref().is_some_and(|state| {
            state.rendering_events.borrow().pending.iter().any(|event| {
                let target = event.target;
                self.window_document_owner_is_current_for_dispatch_scope(
                    target.owner(),
                    target.dispatch_scope(),
                )
            })
        })
    }

    pub(super) fn move_animation_ticks_off_hidden_frames(&self) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        let mut targets = Vec::new();
        state.rendering_events.borrow_mut().pending.retain(|event| {
            if let RealtimeEventPayload::AnimationTransitionScan { style_changed } = event.payload {
                // A style scan may have coalesced a due timeline tick. Keep
                // its style work for the next visible frame and service the
                // timeline without waiting for that frame.
                targets.push(event.target);
                return style_changed;
            }
            true
        });
        for target in targets {
            self.queue_animation_timeline_tick_for_owner(target);
        }
    }

    pub(crate) fn take_realtime_rendering_events(
        &self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
    ) -> Vec<PreparedRealtimeRenderingEvent> {
        let Some(state) = &self.realtime_layout_state else {
            return Vec::new();
        };
        // Like Blink's ScriptedAnimationController::DispatchEvents, remove
        // the entire filtered batch before any callback can enqueue more.
        state.rendering_events.borrow_mut().take(target, kind)
    }

    pub(crate) fn restore_realtime_rendering_events(
        &self,
        target: WindowDocumentTaskTarget,
        uncalled: Vec<PreparedRealtimeRenderingEvent>,
    ) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        if !self.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        ) || !self.page_rendering_update_sender().is_open()
        {
            return;
        }
        state
            .rendering_events
            .borrow_mut()
            .restore(target, uncalled);
    }

    pub(crate) fn dispatch_realtime_rendering_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        event: PreparedRealtimeRenderingEvent,
    ) -> bool {
        // The driver obtains `target` from this running batch's Document
        // list. Only the explicit document.open transaction may rebind it.
        if !self.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        ) || (event.target != target && !event.payload.follows_document_open())
        {
            return false;
        }
        let (element, end) = match event.payload {
            RealtimeEventPayload::PostParseAutofocus => {
                return self.dispatch_authorized_post_parse_autofocus(scope, host_ptr, target);
            }
            RealtimeEventPayload::AnimationTransitionScan { style_changed } => {
                return self.dispatch_authorized_animation_transition_scan(
                    scope,
                    host_ptr,
                    target,
                    style_changed,
                );
            }
            RealtimeEventPayload::DocumentScroll { end } => (None, end),
            RealtimeEventPayload::ElementScroll { element, end } => (Some(element), end),
        };
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let previous_scope = target.dispatch_scope().enter(scope);
        let name = if end { "scrollend" } else { "scroll" };
        let dispatched = if let Some(element) = element {
            super::super::element::construct_simple_event(scope, name, false, false, false)
                .is_some_and(|event| {
                    self.dispatch_public_event_best_effort(
                        scope,
                        host_ptr,
                        EventTargetHandle::Node(element),
                        event,
                        "realtime element scroll",
                    )
                    .is_ok()
                })
        } else {
            crate::window_host::dispatch_document_event_for_handle(
                scope,
                host_ptr,
                resolved.document_handle,
                name,
            )
        };
        target.dispatch_scope().restore(scope, previous_scope);
        dispatched
    }

    pub(super) fn rebind_realtime_rendering_events(
        &self,
        retired: WindowDocumentOwner,
        current: WindowDocumentOwner,
    ) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        let mut events = state.rendering_events.borrow_mut();
        let retired_events: Vec<_> = events
            .pending
            .extract_if(.., |event| event.target.owner() == retired)
            .collect();
        for mut event in retired_events {
            // document.open preserves the Web Document's pending scroll
            // events. Parser completion and compatibility animation scans
            // belong to the retired content and must not be transferred.
            if event.payload.follows_document_open() {
                event.target =
                    WindowDocumentTaskTarget::new(current, event.target.dispatch_scope());
                events.pending.push(event);
            }
        }
    }

    pub(super) fn prune_realtime_rendering_events(&self) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        state.rendering_events.borrow_mut().retain(|event| {
            let target = event.target;
            self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                target.dispatch_scope(),
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        frame_owner_model::{
            DocumentId, FrameDocumentTaskOwner, FrameSchedulerLaneId, LocalWindowId,
        },
        native_bridge::OwnerDispatchScope,
    };

    fn target(document: u64) -> WindowDocumentTaskTarget {
        WindowDocumentTaskTarget::new(
            WindowDocumentOwner::Frame(FrameDocumentTaskOwner::new(
                FrameSchedulerLaneId(1),
                LocalWindowId(2),
                DocumentId(document),
            )),
            OwnerDispatchScope::Top,
        )
    }

    #[test]
    fn realtime_rendering_restores_uncalled_events_ahead_of_reentrant_work() {
        let document = target(3);
        let other_document = target(4);
        let kind = RendererPageRenderingUpdateTaskKind::DocumentScrollEvents;
        let event = |target, payload| PreparedRealtimeRenderingEvent {
            target,
            kind,
            payload,
        };
        let first = RealtimeEventPayload::DocumentScroll { end: false };
        let uncalled = RealtimeEventPayload::DocumentScroll { end: true };
        let next_uncalled = RealtimeEventPayload::ElementScroll {
            element: DomHandle::new(9),
            end: false,
        };
        let reentrant = RealtimeEventPayload::ElementScroll {
            element: DomHandle::new(9),
            end: true,
        };
        let mut events = RealtimeRenderingEvents::default();
        events.queue(event(document, first));
        events.queue(event(other_document, first));
        events.queue(event(document, uncalled));
        events.queue(event(document, next_uncalled));

        let batch = events.take(document, kind);
        let payloads = |entries: &[PreparedRealtimeRenderingEvent]| {
            entries
                .iter()
                .map(|event| event.payload)
                .collect::<Vec<_>>()
        };
        assert_eq!(payloads(&batch), [first, uncalled, next_uncalled]);
        events.queue(event(document, reentrant));
        events.queue(event(document, uncalled));
        events.restore(document, batch.into_iter().skip(1).collect());

        assert_eq!(
            payloads(&events.take(document, kind)),
            [uncalled, next_uncalled, reentrant]
        );
        assert_eq!(payloads(&events.take(other_document, kind)), [first]);
    }
}
