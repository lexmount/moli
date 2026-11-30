//! Document-owned animation callbacks. A timer only wakes the rendering
//! source; one rendering task snapshots and invokes a Document's callback map,
//! followed by layout/observer processing and focus fixup at the ScriptVm
//! rendering boundary. Geometry readers never perform that layout work.

use super::{
    OwnerDispatchScope, PageScriptHost, RuntimeObservableContextToken, WindowDocumentTaskTarget,
    WindowExecutionContextOwner, WindowOperationReceiver,
};
use crate::{
    context_bootstrap::{
        animation_playback_document, current_performance_time_origin,
        publish_document_timeline_sample, remove_replaced_animations_on_element,
        sample_script_animation_frame,
    },
    document_runtime::DomHandle,
    page_task_queue::RendererPageRenderingUpdateTaskKind,
    v8_execution_watchdog::{
        V8ExecutionWatchdog, V8ExecutionWatchdogKind, V8ExecutionWatchdogOutcome,
    },
    window_webidl_callback::WindowWebIdlCallbackFunction,
};

use super::{css_animations::StyleStamp, rendering_updates::PendingRenderingUpdatePayload};
use moli_webapi::animation::animation_creation_order;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

#[derive(Default)]
pub(super) struct AnimationFrameState {
    providers: Vec<AnimationFrameProvider>,
    last_render_opportunity: Option<Instant>,
}

struct AnimationFrameProvider {
    dispatch_scope: OwnerDispatchScope,
    owner: WindowExecutionContextOwner,
    next_handle: u32,
    wake_deadline: Option<Instant>,
    focus_fixup_target: Option<WindowDocumentTaskTarget>,
    observer_target: Option<WindowDocumentTaskTarget>,
    css_target: Option<WindowDocumentTaskTarget>,
    svg_target: Option<WindowDocumentTaskTarget>,
    video_target: Option<WindowDocumentTaskTarget>,
    playback_animations: BTreeMap<u64, v8::Global<v8::Object>>,
    replacement_targets: HashSet<DomHandle>,
    replacement_check_pending: bool,
    replacement_style_stamp: Option<StyleStamp>,
    handles: Vec<u32>,
    callbacks: HashMap<u32, WindowWebIdlCallbackFunction>,
}

impl AnimationFrameProvider {
    fn needs_replacement_check(&self, stamp: StyleStamp) -> bool {
        !self.replacement_targets.is_empty()
            && (self.replacement_check_pending || self.replacement_style_stamp != Some(stamp))
    }
}

impl AnimationFrameState {
    fn next_render_deadline(&self) -> Option<Instant> {
        self.providers
            .iter()
            .filter(|provider| {
                !provider.callbacks.is_empty()
                    || provider.focus_fixup_target.is_some()
                    || provider.observer_target.is_some()
                    || provider.css_target.is_some()
                    || provider.svg_target.is_some()
                    || provider.video_target.is_some()
                    || !provider.playback_animations.is_empty()
                    || provider.replacement_check_pending
            })
            .filter_map(|provider| {
                // Keep the elapsed wake deadline until its rendering task is
                // consumed. Pending rendering work cannot offer more idle time.
                provider.wake_deadline.or_else(|| {
                    self.last_render_opportunity.map(|last| {
                        last + crate::host::HostTimeoutScheduler::ANIMATION_FRAME_INTERVAL
                    })
                })
            })
            .min()
    }

    pub(super) fn retire_owner(&mut self, owner: WindowExecutionContextOwner) {
        self.providers.retain(|provider| provider.owner != owner);
        for provider in &mut self.providers {
            provider.callbacks.retain(|_, callback| {
                callback
                    .relevant_identity()
                    .is_some_and(|identity| identity.owner() != owner)
            });
        }
    }

    pub(super) fn retire_realm(&mut self, token: RuntimeObservableContextToken) {
        for provider in &mut self.providers {
            provider.callbacks.retain(|_, callback| {
                callback
                    .relevant_identity()
                    .is_some_and(|identity| identity.realm_token() != token)
            });
        }
    }

    fn provider_mut(
        &mut self,
        owner: WindowExecutionContextOwner,
    ) -> Option<&mut AnimationFrameProvider> {
        self.providers
            .iter_mut()
            .find(|provider| provider.owner == owner)
    }

    fn ensure_provider(
        &mut self,
        owner: WindowExecutionContextOwner,
        dispatch_scope: OwnerDispatchScope,
    ) -> &mut AnimationFrameProvider {
        if !self
            .providers
            .iter()
            .any(|provider| provider.owner == owner)
        {
            self.providers.push(AnimationFrameProvider {
                dispatch_scope,
                owner,
                next_handle: 0,
                wake_deadline: None,
                focus_fixup_target: None,
                observer_target: None,
                css_target: None,
                svg_target: None,
                video_target: None,
                playback_animations: BTreeMap::new(),
                replacement_targets: HashSet::new(),
                replacement_check_pending: false,
                replacement_style_stamp: None,
                handles: Vec::new(),
                callbacks: HashMap::new(),
            });
        }
        self.provider_mut(owner).expect("provider was inserted")
    }

    fn discard(&mut self, owner: WindowExecutionContextOwner) {
        self.providers.retain(|provider| provider.owner != owner);
    }
}

impl PageScriptHost {
    pub(crate) fn queue_script_animation_frame<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        document: DomHandle,
        animation: v8::Local<'s, v8::Object>,
    ) {
        let Some(target) = self.window_document_task_target_for_node(scope, document) else {
            return;
        };
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let order = animation_creation_order(scope, animation);
        self.animation_frames
            .ensure_provider(owner, dispatch_scope)
            .playback_animations
            .entry(order)
            .or_insert_with(|| v8::Global::new(scope, animation));
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    pub(crate) fn remove_script_animation_frame(&mut self, order: u64) {
        for provider in &mut self.animation_frames.providers {
            provider.playback_animations.remove(&order);
        }
    }

    pub(crate) fn track_animation_replacement_target(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
    ) {
        let Some(document) = self.dom_host().owner_document_handle(element) else {
            return;
        };
        let Some(target) = self.window_document_task_target_for_node(scope, document) else {
            return;
        };
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let provider = self.animation_frames.ensure_provider(owner, dispatch_scope);
        provider.replacement_targets.insert(element);
        provider.replacement_check_pending = true;
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    pub(super) fn remove_replaced_document_animations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        document: DomHandle,
    ) {
        let Some(owner) = self.current_window_execution_context_owner(target.dispatch_scope())
        else {
            return;
        };
        let stamp = self.animation_style_stamp(document);
        let Some(provider) = self.animation_frames.provider_mut(owner) else {
            return;
        };
        if !provider.needs_replacement_check(stamp) {
            return;
        }
        provider.replacement_check_pending = false;
        let mut targets = std::mem::take(&mut provider.replacement_targets);
        targets.retain(|&element| {
            self.dom_host().owner_document_handle(element) == Some(document)
                && remove_replaced_animations_on_element(scope, host_ptr, element)
        });
        let stamp = self.animation_style_stamp(document);
        if let Some(provider) = self.animation_frames.provider_mut(owner) {
            provider.replacement_targets.extend(targets);
            provider.replacement_style_stamp = Some(stamp);
        }
    }

    pub(super) fn queue_animation_replacement_style_changes(&mut self) {
        let changed = self
            .animation_frames
            .providers
            .iter()
            .filter(|provider| !provider.replacement_targets.is_empty())
            .filter_map(|provider| {
                let dispatch_scope = provider.dispatch_scope;
                if self.current_window_execution_context_owner(dispatch_scope)
                    != Some(provider.owner)
                {
                    return None;
                }
                let document = self.window_document_handle_for_dispatch_scope(dispatch_scope)?;
                let target =
                    self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
                (provider.replacement_style_stamp != Some(self.animation_style_stamp(document)))
                    .then_some(target)
            })
            .collect::<Vec<_>>();
        for target in changed {
            self.queue_animation_event_phase(target);
        }
    }

    pub(crate) fn next_idle_period_work_deadline(&self) -> Option<Instant> {
        self.next_html_timer_deadline()
            .into_iter()
            .chain(self.animation_frames.next_render_deadline())
            .chain(self.next_realtime_rendering_deadline())
            .min()
    }

    /// A rendering body can yield to author code several times. Revalidate
    /// its immutable Document target before resolving each later phase; the
    /// initial Page authorization alone cannot survive document.open().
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

    /// DOM changes and focus styling can make the focused element unavailable.
    /// Revalidate it during the same rendering update as the Document's
    /// animation callbacks, including when there are no author callbacks.
    pub(crate) fn queue_focused_document_fixup(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        let Some(active) = self.active_element_handle() else {
            return;
        };
        let Some(document) = self.dom_host().owner_document_handle(active) else {
            return;
        };
        let Some(endpoint) = self.window_endpoint_for_document(document) else {
            return;
        };
        if self.layout_policy().is_realtime() {
            self.request_realtime_rendering_opportunity();
            return;
        }
        let dispatch_scope = endpoint.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            return;
        };
        let provider = self.animation_frames.ensure_provider(owner, dispatch_scope);
        provider.focus_fixup_target = Some(target);
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    pub(crate) fn queue_document_observer_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        dispatch_scope: OwnerDispatchScope,
    ) {
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            return;
        };
        self.animation_frames
            .ensure_provider(owner, dispatch_scope)
            .observer_target = Some(target);
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    fn ensure_document_rendering_wake(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: WindowExecutionContextOwner,
        dispatch_scope: OwnerDispatchScope,
    ) {
        if self
            .animation_frames
            .ensure_provider(owner, dispatch_scope)
            .wake_deadline
            .is_some()
        {
            return;
        }
        let Some(binding) =
            self.clone_window_execution_context_binding(scope, owner, dispatch_scope)
        else {
            self.animation_frames.discard(owner);
            return;
        };
        let deadline = self.queue_window_animation_frame_wake(scope, binding);
        self.animation_frames
            .provider_mut(owner)
            .expect("provider was inserted")
            .wake_deadline = Some(deadline);
    }

    pub(super) fn queue_svg_animation_rendering_wake(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: WindowDocumentTaskTarget,
    ) {
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        self.animation_frames
            .ensure_provider(owner, dispatch_scope)
            .svg_target = Some(target);
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    pub(super) fn queue_css_animation_rendering_wake(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: WindowDocumentTaskTarget,
    ) {
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        self.animation_frames
            .ensure_provider(owner, dispatch_scope)
            .css_target = Some(target);
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    pub(crate) fn has_pending_css_animation_rendering_wake(&self) -> bool {
        self.animation_frames
            .providers
            .iter()
            .any(|provider| provider.css_target.is_some())
    }

    pub(super) fn take_css_animation_rendering_wake(
        &mut self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        let Some(provider) = self
            .animation_frames
            .providers
            .iter_mut()
            .find(|provider| provider.css_target == Some(target))
        else {
            return false;
        };
        provider.css_target = None;
        true
    }

    pub(super) fn queue_document_video_frame_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        dispatch_scope: OwnerDispatchScope,
    ) {
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            return;
        };
        self.animation_frames
            .ensure_provider(owner, dispatch_scope)
            .video_target = Some(target);
        self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
    }

    pub(crate) fn request_window_animation_frame<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: WindowOperationReceiver,
        callback: moli_webidl_callback::WebIdlCallbackFunction,
    ) -> u32 {
        let Some(binding) = receiver.resolve_live_binding(self) else {
            return 0;
        };
        let owner = binding.owner();
        let callback = WindowWebIdlCallbackFunction::new(scope, self, callback);
        if callback.relevant_identity().is_none() {
            return 0;
        }
        // document.open() preserves this callback map and its handle counter.
        // Actual Window retirement removes both through the owner registry.
        let provider = self
            .animation_frames
            .ensure_provider(owner, binding.dispatch_scope());
        let handle = loop {
            provider.next_handle = provider.next_handle.wrapping_add(1);
            if provider.next_handle != 0 && !provider.callbacks.contains_key(&provider.next_handle)
            {
                break provider.next_handle;
            }
        };
        provider.handles.push(handle);
        provider.callbacks.insert(handle, callback);
        if provider.wake_deadline.is_none() {
            // The wake belongs to the Document's default Window realm; each
            // callback independently retains its own relevant/incumbent realms.
            let binding = self
                .clone_window_execution_context_binding(
                    scope,
                    binding.owner(),
                    binding.dispatch_scope(),
                )
                .unwrap_or(binding);
            let deadline = self.queue_window_animation_frame_wake(scope, binding);
            self.animation_frames
                .provider_mut(owner)
                .expect("provider was inserted")
                .wake_deadline = Some(deadline);
        }
        handle
    }

    pub(crate) fn cancel_window_animation_frame(
        &mut self,
        receiver: WindowOperationReceiver,
        handle: u32,
    ) {
        let Some(binding) = receiver.resolve_live_binding(self) else {
            return;
        };
        if let Some(provider) = self.animation_frames.provider_mut(binding.owner()) {
            provider.callbacks.remove(&handle);
        }
    }

    /// Consuming the deadline never invokes page callbacks. The immutable
    /// Document target is validated again by the rendering source's arbiter.
    pub(crate) fn publish_animation_frame_rendering_update(
        &mut self,
        owner: WindowExecutionContextOwner,
    ) {
        let Some(provider) = self.animation_frames.provider_mut(owner) else {
            return;
        };
        let dispatch_scope = provider.dispatch_scope;
        if !self.window_execution_context_owner_is_current(owner, dispatch_scope) {
            self.animation_frames.discard(owner);
            return;
        }
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            self.animation_frames.discard(owner);
            return;
        };
        let provider = self
            .animation_frames
            .provider_mut(owner)
            .expect("provider is current");
        if provider.focus_fixup_target != Some(target) {
            // Unlike the Window's callback map, an old Document's pending
            // focus check must not survive document.open().
            provider.focus_fixup_target = None;
        }
        if provider.observer_target != Some(target) {
            provider.observer_target = None;
        }
        if provider.svg_target != Some(target) {
            provider.svg_target = None;
        }
        if provider.css_target != Some(target) {
            provider.css_target = None;
        }
        if provider.video_target != Some(target) {
            provider.video_target = None;
        }
        if provider.callbacks.is_empty()
            && provider.focus_fixup_target.is_none()
            && provider.observer_target.is_none()
            && provider.css_target.is_none()
            && provider.svg_target.is_none()
            && provider.video_target.is_none()
            && provider.playback_animations.is_empty()
            && !provider.replacement_check_pending
        {
            provider.wake_deadline = None;
            provider.handles.clear();
            return;
        }
        if !self.queue_rendering_update(
            target,
            RendererPageRenderingUpdateTaskKind::AnimationFrameCallbacks,
            PendingRenderingUpdatePayload::AnimationFrameCallbacks(owner),
        ) {
            self.animation_frames.discard(owner);
        }
    }

    pub(super) fn defer_animation_frame_rendering_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: WindowDocumentTaskTarget,
        owner: WindowExecutionContextOwner,
    ) {
        if let Some(provider) = self.animation_frames.provider_mut(owner) {
            provider.wake_deadline = None;
            self.animation_frames.last_render_opportunity = Some(Instant::now());
            self.ensure_document_rendering_wake(scope, owner, target.dispatch_scope());
        }
    }

    pub(super) fn dispatch_authorized_animation_frame_callbacks(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        owner: WindowExecutionContextOwner,
    ) -> bool {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            self.animation_frames.discard(owner);
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let dispatch_scope = target.dispatch_scope();
        let previous_scope = dispatch_scope.enter(scope);
        let time_origin = current_performance_time_origin(scope);
        let frame_epoch_ms = moli_time::unix_epoch_millis();
        let timestamp = moli_time::relative_dom_time_millis(frame_epoch_ms, time_origin);
        self.animation_frames.last_render_opportunity = Some(Instant::now());
        let mut invoked = false;

        if self
            .resolve_current_rendering_update_context(scope, target)
            .is_none()
        {
            self.publish_animation_frame_rendering_update(owner);
            dispatch_scope.restore(scope, previous_scope);
            return invoked;
        }
        publish_document_timeline_sample(scope, resolved.document_handle, timestamp);

        let sample_video = self
            .animation_frames
            .provider_mut(owner)
            .is_some_and(|provider| provider.video_target.take() == Some(target));
        if sample_video {
            invoked |= Self::dispatch_video_frame_callbacks(
                scope,
                host_ptr,
                target,
                time_origin,
                timestamp,
            );
        }
        let (handles, sample_css, sample_svg, queue_video) = self
            .animation_frames
            .provider_mut(owner)
            .map(|provider| {
                provider.wake_deadline = None;
                provider.observer_target = None;
                (
                    std::mem::take(&mut provider.handles),
                    provider.css_target.take() == Some(target),
                    provider.svg_target.take() == Some(target),
                    provider.video_target.is_some(),
                )
            })
            .unwrap_or_default();
        if queue_video {
            self.ensure_document_rendering_wake(scope, owner, dispatch_scope);
        }
        invoked |= self.sample_document_frame_animations(
            scope,
            host_ptr,
            target,
            owner,
            resolved.document_handle,
            frame_epoch_ms,
            sample_css,
        );
        if sample_svg {
            invoked |= self.dispatch_authorized_svg_animation_events(
                scope,
                host_ptr,
                target,
                resolved.document_handle,
            );
        }
        for handle in handles {
            if !self.window_execution_context_owner_is_current(owner, dispatch_scope) {
                self.animation_frames.discard(owner);
                break;
            }
            let callback = self
                .animation_frames
                .provider_mut(owner)
                .and_then(|provider| provider.callbacks.remove(&handle));
            let Some(callback) = callback else {
                continue;
            };
            let Some(prepared) = callback.prepare_execution(scope, host_ptr, None) else {
                continue;
            };
            let watchdog = V8ExecutionWatchdog::arm(
                V8ExecutionWatchdogKind::AnimationFrameCallback,
                scope.thread_safe_handle(),
                std::time::Duration::from_secs(8),
            );
            let execution_scope = crate::script_cleanup::ScriptExecutionScope::enter(scope);
            let receiver = v8::undefined(scope).into();
            let argument = v8::Number::new(scope, timestamp).into();
            let result = prepared.invoke_with_report(
                scope,
                "requestAnimationFrame callback",
                "animation frame callback threw",
                "requestAnimationFrame callback",
                receiver,
                &[argument],
            );
            let attempted = !matches!(
                result,
                crate::webidl_callback_execution::WebIdlCallbackExecutionOutcome::Unavailable
            );
            if !scope.is_execution_terminating()
                && let crate::webidl_callback_execution::WebIdlCallbackExecutionOutcome::Failed(
                    report,
                ) = result
            {
                crate::host::report_window_timer_exception(
                    scope,
                    callback.relevant_identity(),
                    None,
                    &report,
                );
            }
            drop(execution_scope);
            crate::script_cleanup::perform_callback_cleanup_checkpoint(scope);
            let watchdog_outcome = watchdog.disarm();
            if watchdog_outcome == V8ExecutionWatchdogOutcome::TimedOut {
                tracing::warn!("animation frame callback exceeded its execution deadline");
            }
            invoked |= attempted;
        }
        dispatch_scope.restore(scope, previous_scope);
        invoked
    }

    pub(crate) fn dispatch_rendering_focus_fixup(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        animation_owner: Option<WindowExecutionContextOwner>,
    ) -> bool {
        // The realtime frame visits all participants. Skip unrelated realms
        // before resolving a context, which can bootstrap a child or popup.
        if animation_owner.is_none() {
            let Some(document) = self
                .active_element_handle()
                .and_then(|active| self.dom_host().owner_document_handle(active))
            else {
                return false;
            };
            if self.current_rendering_update_document(target) != Some(document) {
                return false;
            }
        }
        let Some((document, context)) =
            self.resolve_current_rendering_update_context(scope, target)
        else {
            return false;
        };
        let dispatch_scope = target.dispatch_scope();
        if !self.window_document_owner_is_current_for_dispatch_scope(target.owner(), dispatch_scope)
        {
            return false;
        }
        // The legacy wake admits focus fixup for one exact Document. Realtime
        // visits every current participant in the rendering opportunity.
        if let Some(owner) = animation_owner {
            let Some(provider) = self
                .animation_frames
                .provider_mut(owner)
                .filter(|provider| provider.focus_fixup_target == Some(target))
            else {
                return false;
            };
            provider.focus_fixup_target = None;
        }
        let scope = &mut v8::ContextScope::new(scope, context);
        let previous_scope = dispatch_scope.enter(scope);
        let invoked = super::super::element::apply_document_focus_fixup(scope, host_ptr, document);
        dispatch_scope.restore(scope, previous_scope);
        invoked
    }

    pub(crate) fn has_pending_realtime_script_animation_frame(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        self.realtime_rendering_target_is_runnable(target)
            && self.animation_frames.providers.iter().any(|provider| {
                provider.dispatch_scope == target.dispatch_scope()
                    && (!provider.playback_animations.is_empty()
                        || provider.replacement_check_pending)
                    && self.current_window_execution_context_owner(provider.dispatch_scope)
                        == Some(provider.owner)
            })
    }

    pub(crate) fn sample_animations_for_realtime_frame(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        frame_epoch_ms: f64,
    ) -> bool {
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return false;
        };
        let Some((document, context)) =
            self.resolve_current_rendering_update_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let previous = dispatch_scope.enter(scope);
        let timestamp = moli_time::relative_dom_time_millis(
            frame_epoch_ms,
            current_performance_time_origin(scope),
        );
        publish_document_timeline_sample(scope, document, timestamp);
        let invoked = self.sample_document_frame_animations(
            scope,
            host_ptr,
            target,
            owner,
            document,
            frame_epoch_ms,
            false,
        );
        dispatch_scope.restore(scope, previous);
        invoked
    }

    fn sample_document_frame_animations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        owner: WindowExecutionContextOwner,
        document: DomHandle,
        frame_epoch_ms: f64,
        sample_css: bool,
    ) -> bool {
        let sampled_playback =
            self.sample_script_animations(scope, host_ptr, target, owner, document);
        let style_stamp = self.animation_style_stamp(document);
        let check_replacements = self
            .animation_frames
            .provider_mut(owner)
            .is_some_and(|provider| provider.needs_replacement_check(style_stamp));
        if sample_css
            || sampled_playback
            || check_replacements
            || self
                .animation_playback_events
                .rendering
                .contains_key(&target)
        {
            self.dispatch_authorized_animation_events(
                scope,
                host_ptr,
                target,
                frame_epoch_ms,
                sample_css,
            )
        } else {
            false
        }
    }

    fn sample_script_animations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        owner: WindowExecutionContextOwner,
        document: DomHandle,
    ) -> bool {
        let Some(provider) = self.animation_frames.provider_mut(owner) else {
            return false;
        };
        let animations = std::mem::take(&mut provider.playback_animations);
        let sampled = !animations.is_empty();
        for (order, animation) in animations {
            if self
                .resolve_current_rendering_update_context(scope, target)
                .is_none()
            {
                break;
            }
            let object = v8::Local::new(scope, &animation);
            if animation_playback_document(scope, object) != Some((host_ptr, document))
                || !sample_script_animation_frame(scope, object)
            {
                continue;
            }
            // A ready promise can consult an author-defined then property and
            // move the animation to another timeline while this frame runs.
            if animation_playback_document(scope, object) == Some((host_ptr, document))
                && let Some(provider) = self.animation_frames.provider_mut(owner)
            {
                provider
                    .playback_animations
                    .entry(order)
                    .or_insert(animation);
            }
        }
        if self
            .animation_frames
            .provider_mut(owner)
            .is_some_and(|provider| !provider.playback_animations.is_empty())
        {
            self.ensure_document_rendering_wake(scope, owner, target.dispatch_scope());
        }
        sampled
    }
}
