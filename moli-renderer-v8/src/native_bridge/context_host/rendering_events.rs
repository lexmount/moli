use super::{PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    page_task_queue::RendererPageRenderingUpdateTaskKind,
};
use moli_page_types::LayoutPolicy;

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

    fn follows_document_open(self, policy: LayoutPolicy) -> bool {
        match self {
            Self::FullscreenError(_) => true,
            // A frame's scroll list follows the Document. The immediate
            // scroll/scrollend pair is scoped to the exact task owner.
            Self::DocumentScroll { .. } | Self::ElementScroll { .. } => policy.is_realtime(),
            Self::PostParseAutofocus | Self::AnimationStartScan(_) => false,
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
    target: WindowDocumentTaskTarget,
    payload: RenderingEvent,
}

impl PreparedRenderingEvent {
    fn can_dispatch_to(&self, target: WindowDocumentTaskTarget, policy: LayoutPolicy) -> bool {
        self.target == target
            || (self.payload.follows_document_open(policy)
                && self.target.dispatch_scope() == target.dispatch_scope()
                && self.target.owner().same_window(target.owner()))
    }

    pub(super) fn target(&self) -> WindowDocumentTaskTarget {
        self.target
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

    pub(super) fn extend(&mut self, target: WindowDocumentTaskTarget, payloads: &[RenderingEvent]) {
        for &payload in payloads {
            self.queue(PreparedRenderingEvent { target, payload });
        }
    }

    pub(super) fn rebind_after_open(
        &mut self,
        retired: WindowDocumentOwner,
        current: WindowDocumentOwner,
        policy: LayoutPolicy,
    ) -> bool {
        self.pending.retain_mut(|event| {
            if event.target.owner() != retired {
                return true;
            }
            let target = WindowDocumentTaskTarget::new(current, event.target.dispatch_scope());
            if !event.can_dispatch_to(target, policy) {
                return false;
            }
            event.target = target;
            true
        });
        !self.pending.is_empty()
    }

    fn take(
        &mut self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
    ) -> Vec<PreparedRenderingEvent> {
        self.pending
            .extract_if(.., |event| {
                event.target == target && event.payload.kind() == kind
            })
            .collect()
    }

    fn restore(&mut self, target: WindowDocumentTaskTarget, uncalled: Vec<PreparedRenderingEvent>) {
        for mut event in uncalled.into_iter().rev() {
            if !event.can_dispatch_to(target, LayoutPolicy::Realtime) {
                continue;
            }
            event.target = target;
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

    pub(super) fn retain(&mut self, keep: impl FnMut(&PreparedRenderingEvent) -> bool) {
        self.pending.retain(keep);
    }
}

impl PageScriptHost {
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
            &[
                RenderingEvent::ElementScroll {
                    element,
                    end: false,
                },
                RenderingEvent::ElementScroll { element, end: true },
            ],
        );
    }

    pub(super) fn queue_realtime_events(
        &self,
        target: WindowDocumentTaskTarget,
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
            state.rendering_events.borrow().pending.iter().any(|event| {
                let target = event.target;
                self.window_document_owner_is_current_for_dispatch_scope(
                    target.owner(),
                    target.dispatch_scope(),
                )
            })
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
        // Like Blink's ScriptedAnimationController::DispatchEvents, remove
        // the entire filtered batch before any callback can enqueue more.
        state.rendering_events.borrow_mut().take(target, kind)
    }

    pub(crate) fn restore_realtime_rendering_events(
        &self,
        target: WindowDocumentTaskTarget,
        uncalled: Vec<PreparedRenderingEvent>,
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

    /// The immediate task already owns its batch. Recheck the Document
    /// between callbacks, just as the frame driver rechecks its running list.
    pub(super) fn dispatch_rendering_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        events: RenderingEvents,
    ) -> bool {
        let dispatch_scope = target.dispatch_scope();
        let Some(document) = self.window_document_handle_for_dispatch_scope(dispatch_scope) else {
            return false;
        };
        let mut dispatched = false;
        for event in events.pending {
            let Some(current) =
                self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            else {
                break;
            };
            if self.window_document_handle_for_dispatch_scope(dispatch_scope) != Some(document) {
                break;
            }
            dispatched |= self.dispatch_rendering_event(scope, host_ptr, current, event);
        }
        dispatched
    }

    pub(crate) fn dispatch_rendering_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        event: PreparedRenderingEvent,
    ) -> bool {
        if !event.can_dispatch_to(target, self.layout_policy())
            || !self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                target.dispatch_scope(),
            )
            || crate::v8_execution_watchdog::V8ExecutionWatchdog::callback_dispatch_has_timed_out(
                scope,
            )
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
                        "realtime element scroll",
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
    fn rendering_events_keep_only_document_work_across_open() {
        for policy in [
            LayoutPolicy::Mock,
            LayoutPolicy::Lazy,
            LayoutPolicy::Realtime,
        ] {
            let mut events = RenderingEvents::default();
            let retired = target(1);
            let current = target(2);
            let first = RenderingEvent::FullscreenError(DomHandle::new(1));
            let second = RenderingEvent::FullscreenError(DomHandle::new(2));
            let scroll = RenderingEvent::DocumentScroll { end: true };
            events.extend(
                retired,
                &[
                    first,
                    second,
                    first,
                    scroll,
                    RenderingEvent::PostParseAutofocus,
                    RenderingEvent::AnimationStartScan(EventTargetHandle::Window),
                ],
            );
            events.rebind_after_open(retired.owner(), current.owner(), policy);
            let fullscreen = events.take(current, first.kind());
            assert_eq!(
                fullscreen
                    .iter()
                    .map(|event| event.payload)
                    .collect::<Vec<_>>(),
                [first, second]
            );
            assert_eq!(
                events.take(current, scroll.kind()).len(),
                usize::from(policy.is_realtime())
            );
            assert!(events.pending.is_empty());
        }
    }

    #[test]
    fn realtime_rendering_restores_uncalled_events_ahead_of_reentrant_work() {
        let document = target(3);
        let other_document = target(4);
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
        events.restore(document, batch.into_iter().skip(1).collect());

        assert_eq!(
            payloads(&events.take(document, kind)),
            [uncalled, next_uncalled, reentrant]
        );
        assert_eq!(payloads(&events.take(other_document, kind)), [first]);
    }
}
