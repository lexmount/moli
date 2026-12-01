use super::rendering_events::RenderingEvent;
use super::window_document_tasks::WindowTaskLedger;
use super::{OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    frame_owner_model::FrameDocumentTaskOwner,
    page_task_queue::{
        RendererPageRenderingUpdateEventId, RendererPageRenderingUpdateTaskId,
        RendererPageRenderingUpdateTaskKind, RenderingUpdateTarget,
    },
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PendingRenderingUpdatePayload {
    DocumentScrollEvents,
    /// One coalesced CSS animation/transition rescan for the whole Document.
    /// Style invalidation queues it so newly started or finished animations and
    /// transitions dispatch their events on a rendering-update turn.
    AnimationTransitionScan,
    AnimationTransitionDeadline,
    /// Flush the main Document's autofocus candidates after DOMContentLoaded.
    /// The candidate is intentionally resolved at execution time.
    PostParseAutofocus,
    EnvironmentChange(PendingEnvironmentChange),
    NonLayoutEnvironmentChange(PendingEnvironmentChange),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PendingEnvironmentChange {
    pub(super) previous_activity: moli_page_types::DocumentActivity,
    pub(super) previous_orientation: moli_page_types::ScreenOrientation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PostParseAutofocusAdmission {
    /// The exact lifecycle owner was replaced before admission.
    StaleOwner,
    /// Focus already exists or the Document has no eligible candidate.
    NotNeeded,
    /// One exact rendering-update entry owns the pending flush.
    Published,
    /// The Page rendering route retired before the entry could be stored.
    RouteClosed,
}

pub(super) type RenderingUpdateState = std::cell::RefCell<
    ExactWindowDocumentTaskLedger<
        RendererPageRenderingUpdateEventId,
        RendererPageRenderingUpdateTaskKind,
        PendingRenderingUpdatePayload,
    >,
>;

impl PageScriptHost {
    /// A normal style read can precede the first lifecycle scan. Keep that
    /// initial style without replacing an already captured before-change style.
    pub(crate) fn observe_initial_transition_style(
        &self,
        handle: crate::document_runtime::DomHandle,
        style: &crate::style_engine::StyloComputedStyleSnapshot,
        is_rendered: impl FnOnce() -> bool,
    ) {
        if !self.has_page_task_capabilities() || !self.dom_host().is_connected(handle) {
            return;
        }
        let Some(dispatch_scope) = self.owner_dispatch_scope_for_node(handle) else {
            return;
        };
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            return;
        };
        // Ancestor styles are needed only for the first baseline. Retained
        // style reads used by this predicate do not recursively admit baselines.
        if self
            .animation_transition
            .document(target.owner())
            .is_some_and(|document| document.before_styles.contains_key(&handle))
            || !is_rendered()
        {
            return;
        }
        self.animation_transition
            .observe_initial_style(target.owner(), handle, style);
    }

    /// Publish post-parse autofocus as a rendering update for the exact main
    /// Document that just completed DOMContentLoaded.
    ///
    /// DOMContentLoaded listeners and their microtasks run before this
    /// admission. Re-checking the exact owner here prevents a listener's
    /// `document.open()` from retargeting old lifecycle work to the replacement
    /// Document.
    pub(crate) fn queue_main_document_post_parse_autofocus(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> PostParseAutofocusAdmission {
        if !self.main_document_task_owner_is_current(owner) {
            return PostParseAutofocusAdmission::StaleOwner;
        }
        if !super::super::element::post_parse_autofocus_is_pending(self) {
            return PostParseAutofocusAdmission::NotNeeded;
        }
        let target = WindowDocumentTaskTarget::new(
            WindowDocumentOwner::Frame(owner),
            OwnerDispatchScope::Top,
        );
        if self.queue_rendering_events(target, &[RenderingEvent::PostParseAutofocus]) {
            PostParseAutofocusAdmission::Published
        } else {
            PostParseAutofocusAdmission::RouteClosed
        }
    }

    /// Queue the Document's pending `scroll` and `scrollend` entries into the
    /// stable rendering source. Route closure retires the Host-local payload;
    /// it never falls back to a timer or hidden drain.
    pub(crate) fn queue_document_scroll_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        let Some(target) = self.current_window_document_task_target(scope) else {
            return false;
        };
        self.queue_rendering_events(
            target,
            &[
                RenderingEvent::DocumentScroll { end: false },
                RenderingEvent::DocumentScroll { end: true },
            ],
        )
    }

    /// Listener registration uses the same Document lifecycle scan as style
    /// invalidation. A running animation owns one start event and one record,
    /// regardless of which producer queued the rendering turn first.
    pub(crate) fn queue_animation_start_scan(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        event_target: EventTargetHandle,
    ) -> bool {
        let target = match event_target {
            EventTargetHandle::Window => self.current_window_document_task_target(scope),
            EventTargetHandle::Node(handle) => {
                self.window_document_task_target_for_node(scope, handle)
            }
            EventTargetHandle::ChildWindow(_) => None,
        };
        let Some(target) = target else {
            return false;
        };
        self.queue_animation_transition_scan_for_target(target)
    }

    /// Queue one coalesced CSS animation/transition rescan for every current
    /// Document. Called from style invalidation (class/style/attribute
    /// mutations) so animations and transitions that start or finish without a
    /// fresh `animationstart` listener registration are still observed.
    ///
    /// This resolves targets from the current registered execution contexts, so
    /// it needs no V8 scope. Repeated invalidations coalesce onto the pending
    /// per-Document entry until its rendering turn consumes it.
    pub(crate) fn queue_animation_transition_scan(&mut self) {
        self.queue_animation_transition_scans(false);
    }

    pub(crate) fn queue_animation_transition_scan_for_style_invalidation(&mut self) {
        self.queue_animation_transition_scans(true);
    }

    fn queue_animation_transition_scans(&mut self, check_sources: bool) {
        // Standalone ScriptVm contexts intentionally do not install Page task
        // capabilities; their DOM mutations have no owner scheduler to receive
        // rendering updates.
        if !self.has_page_task_capabilities() {
            self.animation_transition
                .clear_observed_before_change_styles();
            return;
        }
        let scopes = std::iter::once(OwnerDispatchScope::Top).chain(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .map(OwnerDispatchScope::Child),
        );
        for dispatch_scope in scopes {
            if self
                .current_registered_window_execution_context_identity(dispatch_scope)
                .is_none()
            {
                continue;
            }
            let Some(target) =
                self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            else {
                continue;
            };
            let document = match dispatch_scope {
                OwnerDispatchScope::Top => Some(self.document_handle()),
                OwnerDispatchScope::Child(handle) => {
                    self.child_browsing_context_document_handle(handle)
                }
                OwnerDispatchScope::LightweightPopup(_) => None,
            };
            if check_sources
                && !document.is_some_and(|document| {
                    super::super::element::document_may_have_css_lifecycle(
                        self,
                        document,
                        target.owner(),
                    )
                })
            {
                self.animation_transition
                    .retain_style_baselines(target.owner(), |handle| {
                        self.dom_host().is_connected(handle)
                            && self.dom_host().owner_document_handle(handle) == document
                    });
                continue;
            }
            self.queue_animation_transition_scan_for_target(target);
        }
    }

    fn queue_animation_transition_scan_for_target(
        &mut self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        self.cancel_animation_transition_deadline(target.owner());
        self.animation_transition
            .document_mut(target.owner())
            .note_style_change(self.animation_time());
        self.queue_rendering_update(
            target,
            RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
            PendingRenderingUpdatePayload::AnimationTransitionScan,
        )
    }

    /// Ordinary style observation may discover an effect through an immutable
    /// Host read. Only the owner-local task ledger is mutable here; publishing
    /// work neither enters a context nor invokes script.
    pub(crate) fn queue_animation_timeline_tick(
        &self,
        handle: crate::document_runtime::DomHandle,
    ) -> bool {
        if !self.has_page_task_capabilities() {
            return false;
        }
        let Some(dispatch) = self.owner_dispatch_scope_for_node(handle) else {
            return false;
        };
        let Some(target) = self.current_window_document_task_target_for_dispatch_scope(dispatch)
        else {
            return false;
        };
        self.queue_animation_timeline_tick_for_owner(target)
    }

    pub(crate) fn queue_animation_timeline_tick_for_owner(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        if !self.has_page_task_capabilities()
            || !self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                target.dispatch_scope(),
            )
        {
            return false;
        }
        self.cancel_animation_transition_deadline(target.owner());
        if self
            .rendering_updates
            .borrow()
            .find_key(
                target,
                RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
                |payload| *payload == PendingRenderingUpdatePayload::AnimationTransitionScan,
            )
            .is_some()
        {
            return true;
        }
        self.queue_rendering_update(
            target,
            RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
            PendingRenderingUpdatePayload::AnimationTransitionDeadline,
        )
    }

    fn cancel_animation_transition_deadline(&self, owner: super::WindowDocumentOwner) {
        if let Some(scheduled) = self.animation_transition.take_scheduled_scan(owner) {
            self.rendering_updates.borrow_mut().remove(scheduled.key);
        }
    }

    pub(super) fn retire_animation_transition_state(&mut self, owner: super::WindowDocumentOwner) {
        self.cancel_animation_transition_deadline(owner);
        let retained = self.animation_transition.remove_document(owner);
        for animation in retained {
            if animation.borrow().service_owner.is_none() {
                super::super::element::rehome_animation_service(self, &animation);
            }
            super::super::element::refresh_animation_timeline(self, &animation);
        }
    }

    fn schedule_animation_transition_deadline(&self, target: WindowDocumentTaskTarget) {
        if !self.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        ) || self
            .rendering_updates
            .borrow()
            .find_key(
                target,
                RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
                |payload| *payload == PendingRenderingUpdatePayload::AnimationTransitionScan,
            )
            .is_some()
        {
            return;
        }
        let Some(deadline) =
            super::super::element::next_animation_transition_deadline(self, target.owner())
        else {
            return;
        };
        // Use the owning Document's captured executor, never an ambient Tokio
        // runtime that may not be entered on the JavaScript owner lane.
        let Some(loader) = self.document_resource_loader_for_window_owner(target.owner()) else {
            return;
        };
        let key = self.rendering_updates.borrow_mut().insert(
            target,
            RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
            PendingRenderingUpdatePayload::AnimationTransitionDeadline,
        );
        let task_id = RendererPageRenderingUpdateTaskId::Event(key);
        let sender = self.page_rendering_update_sender().clone();
        let task = loader.task_runner().spawn_abortable(async move {
            tokio::time::sleep_until(deadline.into()).await;
            let _ = sender.send(
                target,
                task_id,
                RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
            );
        });
        self.animation_transition
            .document_mut(target.owner())
            .scheduled_scan =
            Some(super::animation_transition::ScheduledAnimationScan { key, task });
    }

    /// Capture each current Document before changing the native environment.
    /// Repeated updates keep the first viewport/activity baseline; media lists
    /// already retain their own last reported match.
    pub(crate) fn queue_environment_change(&mut self) {
        if self.layout_policy().is_realtime() {
            // Screen commits sample and queue Realtime notifications. They
            // must not also enter the immediate rendering-update FIFO.
            return;
        };
        self.queue_rendering_events(target, &[RenderingEvent::FullscreenError(element)]);
    }

    /// Focus, visibility and orientation are independent platform tasks.
    /// They must run even when rendering opportunities are suspended.
    pub(crate) fn queue_non_layout_environment_change(&mut self) {
        let scopes = std::iter::once(OwnerDispatchScope::Top).chain(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .map(OwnerDispatchScope::Child),
        );
        for dispatch_scope in scopes {
            let Some(target) =
                self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            else {
                continue;
            };
            if self
                .current_registered_window_execution_context_identity(dispatch_scope)
                .is_none()
            {
                continue;
            }
            if self
                .rendering_updates
                .borrow()
                .find_key(
                    RenderingUpdateTarget::Generation(target),
                    RendererPageRenderingUpdateTaskKind::EnvironmentChange,
                    |_| true,
                )
                .is_some()
            {
                continue;
            }
            let change = PendingEnvironmentChange {
                previous_activity: self.document_activity(),
                previous_orientation: self
                    .viewport_surface()
                    .unwrap_or_default()
                    .screen_orientation,
            };
            self.publish_environment_change(target, change);
        }
    }

    fn queue_rendering_update(
        &self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageRenderingUpdateTaskKind,
        payload: PendingRenderingUpdatePayload,
    ) -> bool {
        if self.layout_policy().is_realtime()
            && (matches!(
                payload,
                PendingRenderingUpdatePayload::DocumentScrollEvents
                    | PendingRenderingUpdatePayload::PostParseAutofocus
                    | PendingRenderingUpdatePayload::AnimationTransitionScan
            ) || (self.document_activity().visible
                && payload == PendingRenderingUpdatePayload::AnimationTransitionDeadline))
        {
            return self.queue_realtime_rendering_update(target, kind, payload);
        }
        if self
            .rendering_updates
            .borrow()
            .find_key(target, kind, |pending| pending == &payload)
            .is_some()
        {
            return true;
        }

        let key = self
            .rendering_updates
            .borrow_mut()
            .insert(target, kind, payload);
        let task_id = RendererPageRenderingUpdateTaskId::Event(key);
        if self
            .page_rendering_update_sender()
            .send(target, task_id, kind)
            .is_ok()
        {
            return;
        }

        let removed = self
            .rendering_updates
            .borrow_mut()
            .remove_exact(key, target, kind);
        debug_assert_eq!(
            removed.as_ref().map(|pending| pending.payload()),
            Some(&payload)
        );
        tracing::debug!(
            ?target,
            ?task_id,
            ?kind,
            "retired rendering update after stable route closure"
        );
    }

    pub(crate) fn current_pending_rendering_update_task(
        &self,
        task_id: RendererPageRenderingUpdateTaskId,
    ) -> Option<(RenderingUpdateTarget, RendererPageRenderingUpdateTaskKind)> {
        let RendererPageRenderingUpdateTaskId::Event(key) = task_id else {
            let (id, target) = self.current_rendering_opportunity()?;
            let kind = RendererPageRenderingUpdateTaskKind::FrameLifecycle;
            return (id == task_id).then_some((self.rendering_document_target(target)?, kind));
        };
        let updates = self.rendering_updates.borrow();
        let pending = updates.pending(key)?;
        let current_target = self.current_window_document_task_target_for_dispatch_scope(
            pending.target().dispatch_scope(),
        )?;
        Some((
            RenderingUpdateTarget::Generation(current_target),
            pending.kind(),
        ))
    }

    /// Remove the authorized platform task before entering script so a
    /// reentrant activity change gets its own turn.
    pub(crate) fn apply_authorized_rendering_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        task_id: RendererPageRenderingUpdateTaskId,
        target: RenderingUpdateTarget,
        kind: RendererPageRenderingUpdateTaskKind,
    ) -> anyhow::Result<Option<bool>> {
        let RendererPageRenderingUpdateTaskId::Event(key) = task_id else {
            return Ok(None);
        };
        let Some(payload) = self
            .rendering_updates
            .borrow_mut()
            .remove_exact(key, target, kind)
        else {
            return Ok(None);
        };
        Ok(Some(match payload.into_payload() {
            PendingRenderingUpdatePayload::DocumentScrollEvents => {
                self.dispatch_authorized_document_scroll_events(scope, host_ptr, target)
            }
            PendingRenderingUpdatePayload::AnimationTransitionScan => {
                self.dispatch_authorized_animation_transition_scan(scope, host_ptr, target, true)
            }
            PendingRenderingUpdatePayload::AnimationTransitionDeadline => {
                if self.layout_policy().is_realtime() && self.document_activity().visible {
                    self.queue_animation_timeline_tick_for_owner(target);
                    false
                } else {
                    self.dispatch_authorized_animation_transition_scan(
                        scope, host_ptr, target, false,
                    )
                }
            }
            PendingRenderingUpdatePayload::PostParseAutofocus => {
                self.dispatch_authorized_post_parse_autofocus(scope, host_ptr, target)
            }
            PendingRenderingUpdatePayload::EnvironmentChange(change) => {
                self.dispatch_authorized_environment_change(scope, host_ptr, target, change, true)?
            }
            PendingRenderingUpdatePayload::NonLayoutEnvironmentChange(change) => {
                self.dispatch_authorized_environment_change(scope, host_ptr, target, change, false)?
            }
        }))
    }

    pub(crate) fn discard_pending_rendering_update_task(
        &mut self,
        task_id: RendererPageRenderingUpdateTaskId,
    ) -> bool {
        let RendererPageRenderingUpdateTaskId::Event(key) = task_id else {
            return self.discard_rendering_opportunity(task_id);
        };
        self.rendering_updates.borrow_mut().remove(key).is_some()
    }

    pub(super) fn dispatch_authorized_animation_transition_scan(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        style_changed: bool,
    ) -> bool {
        self.cancel_animation_transition_deadline(target.owner());
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let dispatch_scope = target.dispatch_scope();
        let previous_scope = dispatch_scope.enter(scope);
        let dispatched = if style_changed {
            super::super::element::dispatch_animation_transition_scan(
                scope,
                host_ptr,
                resolved.document_handle,
                target.owner(),
            )
        } else {
            super::super::element::dispatch_animation_timeline_tick(
                scope,
                host_ptr,
                resolved.document_handle,
                target.owner(),
            )
        };
        dispatch_scope.restore(scope, previous_scope);
        self.schedule_animation_transition_deadline(target);
        dispatched
    }

    pub(super) fn dispatch_authorized_post_parse_autofocus(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let dispatch_scope = target.dispatch_scope();
        let previous_scope = dispatch_scope.enter(scope);
        let focused = super::super::element::process_post_parse_autofocus(scope, host_ptr);
        dispatch_scope.restore(scope, previous_scope);
        focused
    }

    fn dispatch_authorized_environment_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        change: PendingEnvironmentChange,
    ) -> anyhow::Result<bool> {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return Ok(false);
        };
        let context_scope = &mut v8::ContextScope::new(scope, resolved.context);
        let previous_scope = target.dispatch_scope().enter(context_scope);
        let global = context_scope.get_current_context().global(context_scope);
        let current_activity = self.document_activity();
        let dispatched = (|| -> anyhow::Result<bool> {
            let mut dispatched = false;
            let window_target = match target.dispatch_scope() {
                OwnerDispatchScope::Child(handle) => {
                    let Some(child_target) = self.current_child_window_event_target(handle) else {
                        return Ok(false);
                    };
                    EventTargetHandle::ChildWindow(child_target)
                }
                _ => EventTargetHandle::Window,
            };

            if change.previous_orientation
                != self
                    .viewport_surface()
                    .unwrap_or_default()
                    .screen_orientation
            {
                dispatched |= crate::context_bootstrap::dispatch_screen_orientation_change(
                    context_scope,
                    global,
                );
                if !self.window_document_owner_is_current_for_dispatch_scope(
                    target.owner(),
                    target.dispatch_scope(),
                ) {
                    return Ok(dispatched);
                }
            }
            // Losing focus precedes hiding; showing precedes gaining focus.
            // Install each intermediate state before its event so callbacks
            // observe that transition, including callbacks in child Documents.
            let previous = change.previous_activity;
            let transitions = [
                (previous.focused && !current_activity.focused).then_some((
                    "blur",
                    moli_page_types::DocumentActivity {
                        focused: false,
                        visible: previous.visible,
                    },
                )),
                (previous.visible != current_activity.visible).then_some((
                    "visibilitychange",
                    moli_page_types::DocumentActivity {
                        focused: previous.focused && current_activity.focused,
                        visible: current_activity.visible,
                    },
                )),
                (!previous.focused && current_activity.focused)
                    .then_some(("focus", current_activity)),
            ];
            for (event_type, activity) in transitions.into_iter().flatten() {
                if !self.window_document_owner_is_current_for_dispatch_scope(
                    target.owner(),
                    target.dispatch_scope(),
                ) {
                    return Ok(dispatched);
                }
                // This is the state exposed during the callback. The Page
                // already scheduled its final activity at commit. A temporary
                // visible state while sending blur must not queue a frame.
                self.document_activity = activity;
                let (event_target, event) = if event_type == "visibilitychange" {
                    let Ok(document) = crate::host::event_target_value(
                        context_scope,
                        host_ptr,
                        EventTargetHandle::Node(resolved.document_handle),
                    ) else {
                        continue;
                    };
                    (
                        EventTargetHandle::Node(resolved.document_handle),
                        crate::host::create_host_event(
                            context_scope,
                            event_type,
                            document,
                            document,
                            true,
                            false,
                        )
                        .ok(),
                    )
                } else {
                    (
                        window_target,
                        super::super::element::construct_simple_event(
                            context_scope,
                            event_type,
                            false,
                            false,
                            false,
                        ),
                    )
                };
                if let Some(event) = event {
                    dispatched |= self
                        .dispatch_public_event_best_effort(
                            context_scope,
                            host_ptr,
                            event_target,
                            event,
                            "document activity event",
                        )
                        .is_ok();
                }
            }

            Ok(dispatched)
        })();
        // A listener can retire its Document midway through the transition.
        // The browser's requested final activity still belongs to the Page.
        self.document_activity = current_activity;
        self.refresh_rendering_opportunity();
        target
            .dispatch_scope()
            .restore(context_scope, previous_scope);
        dispatched
    }
}
