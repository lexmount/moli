use std::collections::{HashMap, HashSet};

use super::animation_playback_events::AnimationPlaybackEvent;
use super::css_transitions::PendingTransitionEvent;
use super::rendering_updates::PendingRenderingUpdatePayload;
use super::{PageScriptHost, WindowDocumentTaskTarget};
use crate::context_bootstrap::{
    animation_playback_rate, animation_start_time, construct_css_animation_event,
    css_animation_clock_is_running, css_animation_event_timing, css_animation_sample_at_frame,
    css_timing::{AnimationEvent, Phase},
    css_transitions, current_performance_time_origin, publish_document_timeline_sample,
    read_animation_current_time, synchronize_css_animations, take_css_animation_cancellation,
    take_css_animation_seek_time,
};
use crate::document_runtime::{DomHandle, EventTargetHandle};
use crate::page_task_queue::RendererPageRenderingUpdateTaskKind;
use crate::style_engine::{CssAnimationPseudoElement, CssAnimationSample};
use moli_webapi::animation::animation_creation_order;

#[derive(Default)]
pub(super) struct CssAnimationEvents {
    documents: HashMap<WindowDocumentTaskTarget, DocumentAnimations>,
}

#[derive(Default)]
struct DocumentAnimations {
    styles: Option<StyleStamp>,
    animations: Vec<ObservedAnimation>,
    samples: HashMap<DomHandle, ElementAnimationSamples>,
}

struct ElementAnimationSamples {
    styles: StyleStamp,
    animations: Vec<CssAnimationSample>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct StyleStamp {
    dom_version: u64,
    style_generation: u64,
    stylesheet_generation: u64,
    viewport_generation: u64,
}

struct ObservedAnimation {
    target: DomHandle,
    animation: v8::Global<v8::Object>,
    animation_order: u64,
    position: usize,
    phase: Phase,
    current_time: f64,
}

struct PendingEvent<'s> {
    target: DomHandle,
    animation: v8::Local<'s, v8::Object>,
    animation_order: u64,
    event: AnimationEvent,
    scheduled_time: Option<f64>,
}

enum DocumentAnimationEvent<'s> {
    Css(PendingEvent<'s>),
    Transition(PendingTransitionEvent),
    Playback(AnimationPlaybackEvent),
}

impl DocumentAnimationEvent<'_> {
    fn scheduled_time(&self) -> Option<f64> {
        match self {
            Self::Css(event) => event.scheduled_time,
            Self::Transition(event) => event.event.scheduled_time,
            Self::Playback(event) => event.scheduled_time,
        }
    }

    fn animation_order(&self) -> u64 {
        match self {
            Self::Css(event) => event.animation_order,
            Self::Transition(event) => event.animation_order,
            Self::Playback(event) => event.animation_order,
        }
    }

    fn transition_target(&self) -> Option<(DomHandle, Option<CssAnimationPseudoElement>)> {
        match self {
            Self::Transition(event) => Some((event.target, event.pseudo_element)),
            _ => None,
        }
    }
}

impl ObservedAnimation {
    fn take_cancellation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
    ) -> Option<PendingEvent<'s>> {
        let elapsed = take_css_animation_cancellation(scope, animation)?;
        let previous = std::mem::replace(&mut self.phase, Phase::Idle);
        matches!(previous, Phase::Before | Phase::Active { .. }).then_some(PendingEvent {
            target: self.target,
            animation,
            animation_order: self.animation_order,
            event: AnimationEvent::cancel(elapsed),
            scheduled_time: None,
        })
    }
}

impl PageScriptHost {
    pub(crate) fn queue_css_animation_events_for_listener(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        event_target: EventTargetHandle,
        event_type: &(impl crate::event_type::EventTypeKey + ?Sized),
    ) {
        let event_type = event_type.as_str();
        let transition = matches!(
            event_type,
            Some("transitionrun" | "transitionstart" | "transitionend" | "transitioncancel")
        );
        if !transition
            && !matches!(
                event_type,
                Some(
                    "animationstart"
                        | "animationiteration"
                        | "animationend"
                        | "animationcancel"
                        | "webkitAnimationStart"
                        | "webkitAnimationIteration"
                        | "webkitAnimationEnd"
                )
            )
        {
            return;
        }
        let target = match event_target {
            EventTargetHandle::Window => self.current_window_document_task_target(scope),
            EventTargetHandle::Node(handle) => {
                self.window_document_task_target_for_node(scope, handle)
            }
            EventTargetHandle::ChildWindow(_) | EventTargetHandle::PopupWindow(_) => None,
        };
        if let Some(target) = target {
            if transition {
                self.observe_transition_events(target);
            }
            self.queue_css_animation_events(target);
        }
    }

    pub(crate) fn queue_css_animation_events_for_node(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        if let Some(target) = self.window_document_task_target_for_node(scope, handle) {
            self.queue_css_animation_events(target);
        }
    }

    pub(crate) fn record_css_animation_samples_for_node(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        samples: Vec<CssAnimationSample>,
    ) {
        let Some(target) = self.window_document_task_target_for_node(scope, handle) else {
            return;
        };
        let Some(document) =
            self.window_document_handle_for_dispatch_scope(target.dispatch_scope())
        else {
            return;
        };
        let styles = self.animation_style_stamp(document);
        let state = self
            .css_animation_events
            .documents
            .entry(target)
            .or_default();
        for observed in state
            .animations
            .iter_mut()
            .filter(|animation| animation.target == handle)
        {
            if let Some(position) = samples
                .iter()
                .position(|sample| sample.animation_order == observed.animation_order)
            {
                observed.position = position;
            }
        }
        state.samples.insert(
            handle,
            ElementAnimationSamples {
                styles,
                animations: samples,
            },
        );
        self.queue_css_animation_events(target);
    }

    pub(crate) fn css_animation_samples_for_node(
        &self,
        handle: DomHandle,
    ) -> &[CssAnimationSample] {
        self.css_animation_sample_entry(handle)
            .map_or(&[], |samples| &samples.animations)
    }

    pub(crate) fn css_animation_samples_are_current(&self, handle: DomHandle) -> bool {
        let Some(samples) = self.css_animation_sample_entry(handle) else {
            return false;
        };
        self.dom_host()
            .owner_document_handle(handle)
            .is_some_and(|document| samples.styles == self.animation_style_stamp(document))
    }

    fn css_animation_sample_entry(&self, handle: DomHandle) -> Option<&ElementAnimationSamples> {
        self.owner_dispatch_scope_for_node(handle)
            .and_then(|scope| self.current_window_document_task_target_for_dispatch_scope(scope))
            .and_then(|target| self.css_animation_events.documents.get(&target))
            .and_then(|document| document.samples.get(&handle))
    }

    fn queue_css_animation_events(&mut self, target: WindowDocumentTaskTarget) {
        self.css_animation_events
            .documents
            .entry(target)
            .or_default();
        self.queue_animation_event_phase(target);
    }

    pub(super) fn queue_animation_event_phase(&mut self, target: WindowDocumentTaskTarget) -> bool {
        self.queue_rendering_update(
            target,
            RendererPageRenderingUpdateTaskKind::AnimationEvents,
            PendingRenderingUpdatePayload::AnimationEvents,
        )
    }

    pub(super) fn discard_document_animation_events(&mut self, target: WindowDocumentTaskTarget) {
        self.css_animation_events.documents.remove(&target);
        self.animation_playback_events.rendering.remove(&target);
        self.discard_css_transitions(target);
    }

    pub(super) fn animation_style_stamp(&self, document: DomHandle) -> StyleStamp {
        let (style_generation, stylesheet_generation) = self
            .style_engine
            .animation_style_generations_for_document(document);
        StyleStamp {
            dom_version: self.dom_host().dom_version(),
            style_generation,
            stylesheet_generation,
            viewport_generation: self.style_viewport_generation.get(),
        }
    }

    pub(super) fn queue_css_animation_style_changes(&mut self) {
        let targets = self
            .css_animation_events
            .documents
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for target in targets {
            let dispatch_scope = target.dispatch_scope();
            if self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
                != Some(target)
            {
                self.discard_document_animation_events(target);
                continue;
            }
            let Some(document) = self.window_document_handle_for_dispatch_scope(dispatch_scope)
            else {
                continue;
            };
            if self.css_animation_events.documents[&target].styles
                != Some(self.animation_style_stamp(document))
            {
                self.queue_css_animation_events(target);
            }
        }
        self.queue_css_transition_style_changes();
        self.queue_animation_replacement_style_changes();
    }

    pub(super) fn dispatch_authorized_animation_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        frame_epoch_ms: f64,
        sample_css: bool,
    ) -> bool {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            self.discard_document_animation_events(target);
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let previous = target.dispatch_scope().enter(scope);
        let document = resolved.document_handle;
        let timestamp = moli_time::relative_dom_time_millis(
            frame_epoch_ms,
            current_performance_time_origin(scope),
        );
        publish_document_timeline_sample(scope, document, timestamp);
        let collecting = self.animation_playback_events.collecting.replace(target);
        let (css, removed_count) = if sample_css {
            self.sample_css_animation_events(scope, target, document, frame_epoch_ms)
        } else {
            (Vec::new(), 0)
        };
        let transitions = if sample_css {
            self.sample_css_transition_events(scope, target, document)
        } else {
            Vec::new()
        };
        self.remove_replaced_document_animations(scope, host_ptr, target, document);

        // Finish notifications settle promises during the rendering checkpoint.
        // Snapshot the event queue afterward so reactions can install listeners.
        crate::script_cleanup::perform_callback_cleanup_checkpoint(scope);
        self.animation_playback_events.collecting = collecting;
        if scope.is_execution_terminating()
            || self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())
                != Some(target)
        {
            self.discard_document_animation_events(target);
            target.dispatch_scope().restore(scope, previous);
            return false;
        }
        let playback = self
            .animation_playback_events
            .rendering
            .remove(&target)
            .unwrap_or_default();
        let css_order = (!playback.is_empty()).then(|| {
            let current = self.css_animation_events.documents.get(&target);
            css.iter()
                .take(removed_count)
                .map(|event| event.animation_order)
                .chain(current.into_iter().flat_map(|state| {
                    state
                        .animations
                        .iter()
                        .map(|animation| animation.animation_order)
                }))
                .enumerate()
                .map(|(position, order)| (order, position as u64))
                .collect::<HashMap<_, _>>()
        });
        let mut pending: Vec<_> = css
            .into_iter()
            .map(DocumentAnimationEvent::Css)
            .chain(
                transitions
                    .into_iter()
                    .map(DocumentAnimationEvent::Transition),
            )
            .chain(playback.into_iter().map(DocumentAnimationEvent::Playback))
            .collect();
        pending.sort_by(|left, right| {
            let left_time = left.scheduled_time();
            let right_time = right.scheduled_time();
            left_time
                .is_some()
                .cmp(&right_time.is_some())
                .then_with(|| {
                    left_time
                        .unwrap_or_default()
                        .total_cmp(&right_time.unwrap_or_default())
                })
                .then_with(|| {
                    let left_target = left.transition_target();
                    let right_target = right.transition_target();
                    if let (Some((left_target, left_pseudo)), Some((right_target, right_pseudo))) =
                        (left_target, right_target)
                    {
                        return self
                            .dom_host()
                            .compare_handles_in_shadow_including_tree_order(
                                left_target,
                                right_target,
                            )
                            .then_with(|| left_pseudo.cmp(&right_pseudo))
                            .then_with(|| left.animation_order().cmp(&right.animation_order()));
                    }
                    if left_target.is_some() || right_target.is_some() {
                        return left_target.is_none().cmp(&right_target.is_none());
                    }
                    let Some(css_order) = &css_order else {
                        return std::cmp::Ordering::Equal;
                    };
                    let composite_order = |event: &DocumentAnimationEvent<'_>| {
                        let order = event.animation_order();
                        css_order
                            .get(&order)
                            .map_or((true, order), |position| (false, *position))
                    };
                    composite_order(left).cmp(&composite_order(right))
                })
        });
        let mut dispatched = false;
        for event in pending {
            if self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())
                != Some(target)
            {
                self.discard_document_animation_events(target);
                break;
            }
            match event {
                DocumentAnimationEvent::Css(pending) => {
                    if let Some(event) =
                        construct_css_animation_event(scope, pending.animation, pending.event)
                    {
                        let _ = self.dispatch_public_event_best_effort(
                            scope,
                            host_ptr,
                            EventTargetHandle::Node(pending.target),
                            event,
                            "CSS animation event",
                        );
                        dispatched = true;
                    }
                }
                DocumentAnimationEvent::Transition(pending) => {
                    let animation = v8::Local::new(scope, &pending.animation);
                    if let Some(event) =
                        css_transitions::construct_event(scope, animation, &pending.event)
                    {
                        let _ = self.dispatch_public_event_best_effort(
                            scope,
                            host_ptr,
                            EventTargetHandle::Node(pending.target),
                            event,
                            "CSS transition event",
                        );
                        dispatched = true;
                    }
                }
                DocumentAnimationEvent::Playback(event) => dispatched |= event.dispatch(scope),
            }
        }
        target.dispatch_scope().restore(scope, previous);
        dispatched
    }

    fn sample_css_animation_events<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowDocumentTaskTarget,
        document: DomHandle,
        frame_epoch_ms: f64,
    ) -> (Vec<PendingEvent<'s>>, usize) {
        let Some(mut state) = self.css_animation_events.documents.remove(&target) else {
            return (Vec::new(), 0);
        };
        let mut pending = Vec::new();
        if state.styles != Some(self.animation_style_stamp(document)) {
            self.refresh_css_animation_targets(scope, document, &mut state, &mut pending);
        }
        let removed_count = pending.len();
        let mut needs_frame = false;
        state.samples.clear();
        let styles = self.animation_style_stamp(document);
        for observed in &mut state.animations {
            let animation = v8::Local::new(scope, &observed.animation);
            let Some(timing) = css_animation_event_timing(scope, animation) else {
                continue;
            };
            let Some((sample, current_time)) =
                css_animation_sample_at_frame(scope, animation, frame_epoch_ms)
            else {
                continue;
            };
            let phase = if sample.current_time.is_some() {
                sample.phase
            } else {
                // A CSSAnimation without an effect still has a phase when
                // its local time is resolved.
                current_time.map_or(Phase::Idle, |time| timing.phase(time, false))
            };
            pending.extend(observed.take_cancellation(scope, animation));
            state
                .samples
                .entry(observed.target)
                .or_insert_with(|| ElementAnimationSamples {
                    styles,
                    animations: Vec::new(),
                })
                .animations
                .push(sample);
            let seek_time = take_css_animation_seek_time(scope, animation).map(|ms| ms / 1000.0);
            let elapsed = current_time.or(seek_time).unwrap_or(observed.current_time);
            let start_time = animation_start_time(scope, animation);
            let rate = animation_playback_rate(scope, animation);
            pending.extend(timing.events(observed.phase, phase, elapsed).map(|event| {
                // A jump against playback direction still emits start then end.
                let boundary_elapsed = match (observed.phase, phase) {
                    (Phase::After, Phase::Before) if rate > 0.0 => timing.start_elapsed_time(),
                    (Phase::Before | Phase::Idle, Phase::After) if rate < 0.0 => {
                        timing.end_elapsed_time()
                    }
                    _ => event.elapsed_time,
                };
                let boundary = (timing.delay + boundary_elapsed).clamp(0.0, timing.end_time());
                PendingEvent {
                    target: observed.target,
                    animation,
                    animation_order: observed.animation_order,
                    event,
                    scheduled_time: start_time
                        .filter(|_| rate != 0.0)
                        .map(|start| start + boundary * 1000.0 / rate),
                }
            }));
            observed.current_time = elapsed;
            observed.phase = phase;
            needs_frame |= css_animation_clock_is_running(scope, animation)
                && timing.next_boundary(phase, rate).is_some();
        }
        self.css_animation_events.documents.insert(target, state);
        if needs_frame {
            self.queue_css_animation_rendering_wake(scope, target);
        }
        (pending, removed_count)
    }

    fn refresh_css_animation_targets<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        document: DomHandle,
        state: &mut DocumentAnimations,
        pending: &mut Vec<PendingEvent<'s>>,
    ) {
        let targets = crate::native_bridge::element::animation_targets_in_document(self, document);
        let mut target_positions = HashMap::new();
        let mut previous = std::mem::take(&mut state.animations)
            .into_iter()
            .enumerate()
            .map(|(position, record)| {
                let target_position = *target_positions.entry(record.target).or_insert(position);
                (
                    record.animation_order,
                    ((target_position, record.position), record),
                )
            })
            .collect::<HashMap<_, _>>();
        let mut retained_targets = HashSet::new();
        let host_ptr = self as *mut Self;
        for (handle, metadata) in targets {
            let Some(wrapper) = self
                .native_bridge_mut()
                .wrap_handle(scope, host_ptr, handle)
            else {
                continue;
            };
            retained_targets.insert(handle);
            for (position, animation) in synchronize_css_animations(scope, wrapper, &metadata)
                .into_iter()
                .enumerate()
            {
                let order = animation_creation_order(scope, animation);
                let mut observed = previous
                    .remove(&order)
                    .map(|(_, record)| record)
                    .unwrap_or_else(|| ObservedAnimation {
                        target: handle,
                        animation: v8::Global::new(scope, animation),
                        animation_order: order,
                        position,
                        phase: Phase::Idle,
                        current_time: 0.0,
                    });
                observed.position = position;
                state.animations.push(observed);
            }
        }
        let mut removed = previous.into_values().collect::<Vec<_>>();
        removed.sort_unstable_by_key(|(position, _)| *position);
        let mut reset_targets = HashSet::new();
        for (_, mut observed) in removed {
            let animation = v8::Local::new(scope, &observed.animation);
            pending.extend(observed.take_cancellation(scope, animation));
            let time = read_animation_current_time(scope, animation)
                .or_else(|| take_css_animation_seek_time(scope, animation))
                .map(|ms| ms / 1000.0)
                .unwrap_or(observed.current_time);
            if let Some(timing) = css_animation_event_timing(scope, animation) {
                pending.extend(
                    timing
                        .events(observed.phase, Phase::Idle, time)
                        .map(|event| PendingEvent {
                            target: observed.target,
                            animation,
                            animation_order: observed.animation_order,
                            event,
                            scheduled_time: None,
                        }),
                );
            }
            if !retained_targets.contains(&observed.target)
                && reset_targets.insert(observed.target)
                && let Some(wrapper) = self
                    .native_bridge()
                    .cached_handle_wrapper(scope, observed.target)
            {
                synchronize_css_animations(scope, wrapper, &[]);
            }
        }
        state.styles = Some(self.animation_style_stamp(document));
    }
}
