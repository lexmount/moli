use super::rendering_events::{RenderingEvent, RenderingEventPhase};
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
use std::time::Duration;

// HTML permits rendering to resume after an implementation-defined interval.
const RENDER_BLOCKING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PendingEnvironmentChange {
    pub(super) previous_activity: moli_page_types::DocumentActivity,
    pub(super) previous_orientation: moli_page_types::ScreenOrientation,
    system_focus: Option<SystemFocusTarget>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SystemFocusTarget {
    document: DomHandle,
    element: Option<DomHandle>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PostParseAutofocusAdmission {
    /// The exact lifecycle owner was replaced before admission.
    StaleOwner,
    /// Autofocus is processed or no candidates remain.
    NotNeeded,
    /// One exact rendering-update entry owns the pending flush.
    Published,
    /// The Page rendering route retired before the entry could be stored.
    RouteClosed,
}

pub(super) enum PendingRenderingUpdatePayload {
    DocumentReveal,
    EnvironmentChange(PendingEnvironmentChange),
    SvgAnimationEvents(DomHandle),
    IntersectionObserverDelivery(super::WindowExecutionContextOwner),
}

pub(super) type RenderingUpdateState = WindowTaskLedger<
    RendererPageRenderingUpdateEventId,
    RendererPageRenderingUpdateTaskKind,
    PendingRenderingUpdatePayload,
    RenderingUpdateTarget,
>;

impl PageScriptHost {
    pub(crate) fn resolve_current_rendering_update_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowDocumentTaskTarget,
    ) -> Option<(
        crate::document_runtime::DomHandle,
        v8::Local<'s, v8::Context>,
    )> {
        if scope.is_execution_terminating()
            || !self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                target.dispatch_scope(),
            )
        {
            return None;
        }
        let resolved = self.resolve_authorized_window_document_task_context(scope, target)?;
        Some((resolved.document_handle, resolved.context))
    }

    pub(crate) fn queue_document_observer_update(
        &self,
        _scope: &mut v8::PinScope<'_, '_>,
        dispatch_scope: OwnerDispatchScope,
    ) {
        if self
            .current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            .is_some()
        {
            self.request_document_frame();
        }
    }

    /// Request an initial opportunity from a completed Document lifecycle, not
    /// from Window registration. Native rendering work never acquires a timer.
    pub(crate) fn queue_document_reveal_for_dispatch_scope(
        &mut self,
        dispatch_scope: OwnerDispatchScope,
    ) -> bool {
        // Standalone DOM hosts have no Page rendering source.
        if self.page_task_capabilities.get().is_none() {
            return false;
        }
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            return false;
        };
        let Some(document) = self.current_rendering_update_document(target) else {
            return false;
        };
        if !self.document_needs_reveal(document) {
            return false;
        }
        let binding = RenderingUpdateTarget::Generation(target);
        if self.rendering_updates.contains_target(binding) {
            return true;
        }
        // A scheduled frame already reveals its participating Documents.
        // Keep that demand alive even if the last rAF is cancelled.
        if self.current_rendering_opportunity().is_some()
            && !self.rendering_update_is_blocked(target)
        {
            self.request_document_frame();
            return true;
        }
        self.queue_rendering_update(
            binding,
            RendererPageRenderingUpdateTaskKind::DocumentReveal,
            PendingRenderingUpdatePayload::DocumentReveal,
        )
    }

    pub(crate) fn queue_visible_document_reveals(&mut self) {
        for dispatch_scope in self.rendering_update_document_scopes() {
            self.queue_document_reveal_for_dispatch_scope(dispatch_scope);
        }
    }

    pub(crate) fn queue_document_intersection_delivery(
        &mut self,
        target: WindowDocumentTaskTarget,
        owner: super::WindowExecutionContextOwner,
    ) {
        self.queue_rendering_update(
            RenderingUpdateTarget::Generation(target),
            RendererPageRenderingUpdateTaskKind::IntersectionObserverDelivery,
            PendingRenderingUpdatePayload::IntersectionObserverDelivery(owner),
        );
    }

    /// Publish post-parse autofocus as a rendering update for the exact main
    /// Document after DOMContentLoaded or a subsequent candidate insertion.
    ///
    /// The DOMContentLoaded completion caller admits after its listeners and
    /// microtasks. Re-checking the exact owner here prevents a listener's
    /// `document.open()` from retargeting old lifecycle work to the replacement
    /// Document.
    pub(crate) fn queue_main_document_post_parse_autofocus(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> PostParseAutofocusAdmission {
        if !self.main_document_task_owner_is_current(owner) {
            return PostParseAutofocusAdmission::StaleOwner;
        }
        let target = WindowDocumentTaskTarget::new(
            WindowDocumentOwner::Frame(owner),
            OwnerDispatchScope::Top,
        );
        self.queue_document_post_parse_autofocus(target, self.document_handle())
    }

    pub(super) fn queue_document_post_parse_autofocus(
        &mut self,
        target: WindowDocumentTaskTarget,
        document: crate::document_runtime::DomHandle,
    ) -> PostParseAutofocusAdmission {
        if !super::super::element::post_parse_autofocus_is_pending(self, document) {
            return PostParseAutofocusAdmission::NotNeeded;
        }
        if self
            .rendering_updates
            .find_key(
                RenderingUpdateTarget::Generation(target),
                RendererPageRenderingUpdateTaskKind::DocumentReveal,
                |_| true,
            )
            .is_some()
        {
            return PostParseAutofocusAdmission::Published;
        }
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
            .animation_service
            .has_style_baseline(target.owner(), handle)
            || !is_rendered()
        {
            return;
        }
        self.animation_service
            .observe_initial_style(target.owner(), handle, style);
    }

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
            EventTargetHandle::ChildWindow(_) | EventTargetHandle::PopupWindow(_) => None,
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
            self.animation_service.clear_observed_before_change_styles();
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
                    super::super::animation::css::document_may_have_css_lifecycle(
                        self,
                        document,
                        target.owner(),
                    )
                })
            {
                self.animation_service
                    .discard_detached_baselines(target.owner(), |handle| {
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
        self.animation_service
            .note_style_change(target.owner(), self.animation_time());
        self.queue_rendering_events(
            target,
            &[RenderingEvent::Animation {
                style_changed: true,
                deadline: None,
            }],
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
        self.queue_rendering_events(
            target,
            &[RenderingEvent::Animation {
                style_changed: false,
                deadline: None,
            }],
        )
    }

    pub(super) fn replace_animation_document_owner(
        &self,
        owner: super::WindowDocumentOwner,
        replacement: Option<WindowDocumentTaskTarget>,
    ) {
        super::super::animation::service::replace_document_owner(self, owner, replacement);
    }

    pub(crate) fn queue_fullscreen_error(&mut self, document: DomHandle, element: DomHandle) {
        let Some(target) = self
            .owner_dispatch_scope_for_node(document)
            .and_then(|owner| self.current_window_document_task_target_for_dispatch_scope(owner))
        else {
            return;
        };
        self.queue_rendering_events(target, &[RenderingEvent::FullscreenError(element)]);
    }

    /// Focus, visibility and orientation are independent platform tasks.
    /// They must run even when rendering opportunities are suspended.
    pub(crate) fn queue_non_layout_environment_change(&mut self) {
        self.queue_environment_task(None);
    }

    pub(crate) fn queue_document_activity_change(
        &mut self,
        next: moli_page_types::DocumentActivity,
    ) {
        // Reveal and autofocus run before the queued environment change. A
        // newly focused control has already received its own DOM focus events.
        let focus_target = (self.document_activity().focused != next.focused).then(|| {
            let (document, element) = self.focused_document_and_element();
            SystemFocusTarget { document, element }
        });
        self.queue_environment_task(focus_target);
    }

    fn queue_environment_task(&mut self, focus_target: Option<SystemFocusTarget>) {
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
            let system_focus = focus_target.filter(|focus| {
                self.current_rendering_update_document(target) == Some(focus.document)
            });
            if let Some(key) = self.rendering_updates.find_key(
                RenderingUpdateTarget::Generation(target),
                RendererPageRenderingUpdateTaskKind::EnvironmentChange,
                |_| true,
            ) {
                // Only the selected Document owns system focus events. Update
                // that recipient if this activity change coalesces with an
                // environment update already queued for the same Window.
                if focus_target.is_some()
                    && let Some(PendingRenderingUpdatePayload::EnvironmentChange(change)) =
                        self.rendering_updates.payload_mut(key)
                {
                    change.system_focus = system_focus;
                }
                continue;
            }
            let change = PendingEnvironmentChange {
                previous_activity: self.document_activity(),
                previous_orientation: self
                    .viewport_surface()
                    .unwrap_or_default()
                    .screen_orientation,
                system_focus,
            };
            self.queue_rendering_update(
                RenderingUpdateTarget::Generation(target),
                RendererPageRenderingUpdateTaskKind::EnvironmentChange,
                PendingRenderingUpdatePayload::EnvironmentChange(change),
            );
        }
    }

    pub(crate) fn queue_element_scroll_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
    ) {
        let Some(target) = self.window_document_task_target_for_node(scope, element) else {
            return;
        };
        self.queue_rendering_events(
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

    /// A frame and its Document-owned entries can survive document.open().
    /// Lightweight popups already have a single owner per Web Document.
    pub(crate) fn rendering_document_target(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> Option<RenderingUpdateTarget> {
        if let WindowDocumentOwner::Frame(owner) = target.owner() {
            return Some(RenderingUpdateTarget::Document {
                scope: target.dispatch_scope(),
                identity: self.frame_owner_store.document_identity(owner)?,
            });
        }
        Some(RenderingUpdateTarget::Generation(target))
    }

    pub(super) fn queue_rendering_update(
        &mut self,
        target: RenderingUpdateTarget,
        kind: RendererPageRenderingUpdateTaskKind,
        payload: PendingRenderingUpdatePayload,
    ) -> bool {
        let key = self.rendering_updates.insert(target, kind, payload);
        let task_id = RendererPageRenderingUpdateTaskId::Event(key);
        if self
            .page_rendering_update_sender()
            .send(target, task_id, kind)
            .is_ok()
        {
            return true;
        }

        let removed = self.rendering_updates.remove_exact(key, target, kind);
        debug_assert!(removed.is_some());
        tracing::debug!(
            ?target,
            ?task_id,
            ?kind,
            "retired rendering update after stable route closure"
        );
        false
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
        let pending = self.rendering_updates.pending(key)?;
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
        let Some(payload) = self.rendering_updates.remove_exact(key, target, kind) else {
            return Ok(None);
        };
        let Some(target) = self.resolve_rendering_update_target(target) else {
            return Ok(Some(false));
        };
        let documents = self.document_reveal_targets_for_rendering_update(target);
        let mut invoked = self.reveal_rendering_documents(scope, host_ptr, &documents);
        let payload = payload.into_payload();
        if self.current_rendering_update_document(target).is_none() {
            self.discard_rendering_update_payload(payload);
            return Ok(Some(invoked));
        }
        invoked |= match payload {
            PendingRenderingUpdatePayload::DocumentReveal => false,
            PendingRenderingUpdatePayload::SvgAnimationEvents(document) => {
                self.dispatch_authorized_svg_animation_events(scope, host_ptr, target, document)
            }
            PendingRenderingUpdatePayload::IntersectionObserverDelivery(owner) => {
                let Some(resolved) =
                    self.resolve_authorized_window_document_task_context(scope, target)
                else {
                    return Ok(Some(false));
                };
                let scope = &mut v8::ContextScope::new(scope, resolved.context);
                let previous = target.dispatch_scope().enter(scope);
                let watchdog = crate::v8_execution_watchdog::V8ExecutionWatchdog::arm(
                    crate::v8_execution_watchdog::V8ExecutionWatchdogKind::RenderingObservers,
                    scope.thread_safe_handle(),
                    crate::v8_execution_watchdog::SCRIPT_TURN_WATCHDOG_TIMEOUT,
                );
                crate::observer_runtime::deliver_document_intersections(
                    scope, host_ptr, owner, target,
                );
                watchdog.disarm();
                target.dispatch_scope().restore(scope, previous);
                true
            }
            PendingRenderingUpdatePayload::EnvironmentChange(change) => {
                let mut dispatched =
                    self.dispatch_authorized_environment_change(scope, host_ptr, target, change)?;
                // Hiding the page cancels frame admission. Deliver already due
                // playback notifications (e.g. finish()) without running rAF or
                // presenting a hidden frame. Future boundaries stay on the timeline.
                if change.previous_activity.visible && !self.document_activity().visible {
                    for event in self.take_rendering_events(target, RenderingEventPhase::Animation)
                    {
                        dispatched |= self.dispatch_rendering_event(scope, host_ptr, event);
                    }
                }
                dispatched
            }
        };
        Ok(Some(invoked))
    }

    pub(crate) fn can_apply_unobserved_document_reveal(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        self.document_reveal_targets_for_rendering_update(target)
            .into_iter()
            .all(|(target, document)| {
                !self.document_reveal_has_observers(target, document)
                    && !super::super::element::post_parse_autofocus_is_pending(self, document)
            })
    }

    pub(crate) fn apply_unobserved_document_reveal(
        &mut self,
        task_id: RendererPageRenderingUpdateTaskId,
        target: WindowDocumentTaskTarget,
    ) -> Option<bool> {
        let RendererPageRenderingUpdateTaskId::Event(key) = task_id else {
            return None;
        };
        let documents = self.document_reveal_targets_for_rendering_update(target);
        self.rendering_updates.remove_exact(
            key,
            RenderingUpdateTarget::Generation(target),
            RendererPageRenderingUpdateTaskKind::DocumentReveal,
        )?;
        for (target, document) in documents {
            if self.current_rendering_update_document(target) == Some(document)
                && self.document_needs_reveal(document)
            {
                self.dom_host_mut()
                    .node_mut(document)?
                    .data_mut()
                    .as_document_mut()?
                    .mark_revealed();
            }
        }
        Some(false)
    }

    pub(crate) fn discard_pending_rendering_update_task(
        &mut self,
        task_id: RendererPageRenderingUpdateTaskId,
    ) -> bool {
        let RendererPageRenderingUpdateTaskId::Event(key) = task_id else {
            return self.discard_rendering_opportunity(task_id);
        };
        let Some(pending) = self.rendering_updates.remove(key) else {
            return false;
        };
        self.discard_rendering_update_payload(pending.into_payload());
        true
    }

    fn discard_rendering_update_payload(&mut self, payload: PendingRenderingUpdatePayload) {
        if let PendingRenderingUpdatePayload::SvgAnimationEvents(document) = payload {
            self.discard_svg_document_events(document);
        }
    }

    /// Freeze the participating generations before any callbacks. The frame
    /// itself survives document.open(), but work for a new generation waits
    /// until its own turn.
    pub(crate) fn rendering_opportunity_documents(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
    ) -> Vec<(WindowDocumentTaskTarget, DomHandle)> {
        (0..)
            .map_while(|index| self.rendering_document(id, root, index))
            .filter_map(|target| {
                let document = self.current_rendering_update_document(target)?;
                (!super::super::document::document_is_hidden(self, document))
                    .then_some((target, document))
            })
            .collect()
    }

    pub(crate) fn reveal_rendering_documents(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        documents: &[(WindowDocumentTaskTarget, DomHandle)],
    ) -> bool {
        // Reveal in frame-tree order before flushing autofocus. Revalidate
        // each captured owner after every earlier Document's listeners.
        let mut invoked = false;
        for &(document_target, _) in documents {
            invoked |= self.reveal_document_for_rendering_update(scope, host_ptr, document_target);
        }
        for &(document_target, document) in documents {
            if self.current_rendering_update_document(document_target) == Some(document)
                && self.top_level_document_for_document(document) == Some(document)
                && !super::super::document::document_is_hidden(self, document)
                && super::super::element::post_parse_autofocus_is_pending(self, document)
            {
                invoked |=
                    self.dispatch_authorized_post_parse_autofocus(scope, host_ptr, document_target);
            }
        }
        invoked
    }

    /// Reveal at the beginning of every actual rendering opportunity. The
    /// intrinsic event's nullable transition is null without an inbound transfer.
    fn reveal_document_for_rendering_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        let Some(document_handle) = self.current_rendering_update_document(target) else {
            return false;
        };
        if !self.document_needs_reveal(document_handle) {
            return false;
        }
        let Some(document) = self
            .dom_host_mut()
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        document.mark_revealed();
        if !self.document_reveal_has_observers(target, document_handle) {
            // A WindowProxy facade alone cannot observe this event. Do not
            // materialize an otherwise unobserved initial child realm merely
            // to construct a disposable event wrapper.
            return false;
        }
        let Some((_, context)) = self.resolve_current_rendering_update_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let dispatch_scope = target.dispatch_scope();
        let previous = dispatch_scope.enter(scope);
        let watchdog = crate::v8_execution_watchdog::V8ExecutionWatchdog::arm(
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::LifecycleEvent,
            scope.thread_safe_handle(),
            crate::v8_execution_watchdog::SCRIPT_TURN_WATCHDOG_TIMEOUT,
        );
        let dispatched = if let Some(event) =
            crate::context_bootstrap::construct_original_page_reveal_event(scope)
        {
            let event_target = match dispatch_scope {
                OwnerDispatchScope::Top => Some(EventTargetHandle::Window),
                OwnerDispatchScope::Child(handle) => self
                    .current_child_window_event_target(handle)
                    .map(EventTargetHandle::ChildWindow),
                OwnerDispatchScope::LightweightPopup(id) => self
                    .current_popup_window_event_target(id)
                    .map(EventTargetHandle::PopupWindow),
            };
            event_target.is_some_and(|event_target| {
                self.dispatch_public_event_best_effort(
                    scope,
                    host_ptr,
                    event_target,
                    event,
                    "document reveal event",
                )
                .is_ok()
            })
        } else {
            false
        };
        if watchdog.disarm() == crate::v8_execution_watchdog::V8ExecutionWatchdogOutcome::TimedOut {
            tracing::warn!("document reveal event exceeded its execution deadline");
        }
        dispatch_scope.restore(scope, previous);
        dispatched
    }

    pub(super) fn current_rendering_update_document(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> Option<crate::document_runtime::DomHandle> {
        if !self.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        ) {
            return None;
        }
        let document = match target.dispatch_scope() {
            OwnerDispatchScope::Top => Some(self.document_handle()),
            OwnerDispatchScope::Child(handle) => {
                self.child_browsing_context_document_handle(handle)
            }
            OwnerDispatchScope::LightweightPopup(id) => self.lightweight_popup_document_handle(id),
        }?;
        self.document_is_fully_active(document).then_some(document)
    }

    pub(super) fn rendering_update_is_blocked(&self, target: WindowDocumentTaskTarget) -> bool {
        let Some(document) = self.current_rendering_update_document(target) else {
            return false;
        };
        if !self.document_has_active_render_blockers(document)
            && !self.document_has_expect_link_blocker(document)
        {
            return false;
        }
        let started_at = match target.dispatch_scope() {
            OwnerDispatchScope::Top => Some(self.main_document_render_blocking_start()),
            OwnerDispatchScope::Child(frame) => self
                .child_browsing_contexts
                .get(&frame)
                .map(|entry| entry.performance_time_origin().started_at()),
            OwnerDispatchScope::LightweightPopup(id) => {
                self.lightweight_popup_document_started_at(id)
            }
        };
        started_at.is_some_and(|started_at| started_at.elapsed() < RENDER_BLOCKING_TIMEOUT)
    }

    fn document_needs_reveal(&self, document: crate::document_runtime::DomHandle) -> bool {
        !super::super::document::document_is_hidden(self, document)
            && self
                .dom_host()
                .node(document)
                .and_then(|node| node.as_document())
                .is_some_and(|document| !document.has_been_revealed())
    }

    fn document_has_page_reveal_content_attribute(
        &self,
        document: crate::document_runtime::DomHandle,
    ) -> bool {
        self.dom_host()
            .node(document)
            .and_then(|node| node.as_document())
            .and_then(|data| data.body_or_frameset_handle(self.dom_host().dom(), document))
            .and_then(|body| self.dom_host().node(body))
            .and_then(|node| node.as_element())
            .is_some_and(|body| body.attribute("onpagereveal").is_some())
    }

    fn document_reveal_has_observers(
        &self,
        target: WindowDocumentTaskTarget,
        document: crate::document_runtime::DomHandle,
    ) -> bool {
        if self
            .current_registered_window_execution_context_identity(target.dispatch_scope())
            .is_some()
        {
            // Existing realms may own retained/adopted wrappers in another world.
            return true;
        }
        match target.dispatch_scope() {
            OwnerDispatchScope::Top => {
                let event = self.prepare_native_event_dispatch(
                    EventTargetHandle::Window,
                    EventTargetHandle::Window,
                    "pagereveal",
                );
                self.native_event_has_observers(&event)
            }
            OwnerDispatchScope::Child(handle) => {
                self.current_child_window_event_target(handle)
                    .is_some_and(|target| {
                        self.child_window_has_event_listener(target, "pagereveal")
                    })
                    || self.document_has_page_reveal_content_attribute(document)
            }
            OwnerDispatchScope::LightweightPopup(_) => true,
        }
    }

    fn resolve_rendering_update_target(
        &self,
        target: RenderingUpdateTarget,
    ) -> Option<WindowDocumentTaskTarget> {
        match target {
            RenderingUpdateTarget::Generation(target) => Some(target),
            RenderingUpdateTarget::Document { scope, identity } => {
                let current = self.current_window_document_task_target_for_dispatch_scope(scope)?;
                let owner = current.owner().frame_document_owner()?;
                (self.frame_owner_store.document_identity(owner)? == identity).then_some(current)
            }
        }
    }

    fn document_reveal_targets_for_rendering_update(
        &self,
        selected: WindowDocumentTaskTarget,
    ) -> Vec<(WindowDocumentTaskTarget, crate::document_runtime::DomHandle)> {
        let mut roots = std::collections::HashSet::new();
        for target in std::iter::once(selected).chain(
            self.rendering_updates
                .targets()
                .filter_map(|target| self.resolve_rendering_update_target(target)),
        ) {
            if let Some(document) = self.current_rendering_update_document(target)
                && let Some(root) = self.top_level_document_for_document(document)
            {
                roots.insert(root);
            }
        }
        // A top-level rendering opportunity includes its active descendants,
        // including new iframes that have not published a payload of their own.
        let documents = self
            .rendering_update_document_scopes()
            .into_iter()
            .filter_map(|scope| {
                let target = self.current_window_document_task_target_for_dispatch_scope(scope)?;
                let document = self.current_rendering_update_document(target)?;
                let root = self.top_level_document_for_document(document)?;
                (roots.contains(&root)
                    && !super::super::document::document_is_hidden(self, document))
                .then_some((target, document))
            })
            .collect::<Vec<_>>();
        if documents.iter().any(|(_, document)| {
            self.document_needs_reveal(*document)
                || super::super::element::post_parse_autofocus_is_pending(self, *document)
        }) {
            documents
        } else {
            Vec::new()
        }
    }

    fn rendering_update_document_scopes(&self) -> Vec<OwnerDispatchScope> {
        let mut roots = vec![(OwnerDispatchScope::Top, self.document_handle())];
        let mut popups = self
            .lightweight_popup_browsing_contexts
            .keys()
            .copied()
            .collect::<Vec<_>>();
        popups.sort_unstable();
        roots.extend(popups.into_iter().filter_map(|id| {
            self.lightweight_popup_document_handle(id)
                .map(|document| (OwnerDispatchScope::LightweightPopup(id), document))
        }));
        let mut scopes = Vec::new();
        for (root, document) in roots {
            scopes.push(root);
            scopes.extend(
                self.child_browsing_context_handles_in_document_order_for_document(document)
                    .into_iter()
                    .map(OwnerDispatchScope::Child),
            );
        }
        scopes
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
                if event_type != "visibilitychange" {
                    if let Some(focus) = change.system_focus {
                        dispatched |= super::super::element::dispatch_system_focus_change(
                            context_scope,
                            host_ptr,
                            focus.document,
                            focus.element,
                            window_target,
                            activity.focused,
                        );
                    }
                    continue;
                }
                let event_target = EventTargetHandle::Node(resolved.document_handle);
                let Ok(document) =
                    crate::host::event_target_value(context_scope, host_ptr, event_target)
                else {
                    continue;
                };
                if let Ok(event) = crate::host::create_host_event(
                    context_scope,
                    event_type,
                    document,
                    document,
                    true,
                    false,
                ) {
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
