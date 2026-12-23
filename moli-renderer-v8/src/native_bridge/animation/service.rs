use super::{css, events};
use crate::{
    animation_model::{Animation, AnimationKind, AnimationUpdates},
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget},
};
use moli_animation::AnimationPhase;
use std::time::Instant;

pub(crate) fn animation_owner_for_node(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<WindowDocumentOwner> {
    animation_task_target(runtime, handle).map(WindowDocumentTaskTarget::owner)
}

pub(super) fn animation_task_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<WindowDocumentTaskTarget> {
    let dispatch = runtime.owner_dispatch_scope_for_node(handle)?;
    runtime.current_window_document_task_target_for_dispatch_scope(dispatch)
}

pub(super) fn animation_event_target(
    runtime: &PageScriptHost,
    instance: &Animation,
) -> Option<(WindowDocumentTaskTarget, DomHandle)> {
    let state = instance.borrow();
    let owner = state.service_owner?;
    (runtime.current_window_document_task_target_for_dispatch_scope(owner.dispatch_scope())
        == Some(owner))
    .then(|| {
        let target = state
            .css_owner()
            .or_else(|| state.target())
            .unwrap_or_else(|| runtime.document_handle());
        (owner, target)
    })
}

pub(crate) fn commit_animation_update(
    runtime: &PageScriptHost,
    instance: &Animation,
    registry_target: DomHandle,
    association_changed: bool,
) {
    let transition_state = runtime.animation_service();
    let (old, target, id, missing_service) = {
        let mut state = instance.borrow_mut();
        let target = state.target();
        let old = std::mem::replace(&mut state.registered_target, target);
        if state.execution_owner.is_none()
            && let Some(dispatch) = runtime.owner_dispatch_scope_for_node(registry_target)
        {
            state.execution_owner =
                runtime.current_window_document_task_target_for_dispatch_scope(dispatch);
        }
        (
            old,
            target,
            state.playback.id(),
            state.service_owner.is_none(),
        )
    };
    if old != target {
        if let Some(old) = old {
            transition_state.remove_script_reference(old, id);
        }
        if let Some(target) = target {
            transition_state.index_effect(target, instance);
        }
    }
    if old != target || association_changed || missing_service {
        let owner = animation_service_owner(runtime, instance);
        transition_state.move_service_owner(instance, owner);
    }
    if let Some((owner, target)) = animation_event_target(runtime, instance) {
        let updates = events::observe_animation_phase(instance, target, runtime.animation_time());
        transition_state.activate(owner.owner(), instance);
        events::queue_animation_updates(runtime, owner.owner(), updates);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
    // A seek or cancellation can change the sample even on a paused
    // timeline. Retargeting must also remove the old effect. CSS effects
    // may not have been added to the script index before their first edit.
    let previous = old.or_else(|| instance.borrow().css_owner());
    let targets = previous
        .into_iter()
        .chain(target.filter(|&node| Some(node) != previous));
    if runtime.invalidate_sampled_animations(targets) {
        runtime.request_realtime_rendering_opportunity();
    }
}

pub(super) fn active_animation_timing_target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<WindowDocumentTaskTarget> {
    if !runtime.document_is_fully_active(document) {
        return None;
    }
    animation_task_target(runtime, document)
}

fn animation_service_owner(
    runtime: &PageScriptHost,
    animation: &Animation,
) -> Option<WindowDocumentTaskTarget> {
    let state = animation.borrow();
    // Advance the animation in the same Document that dispatches its playback
    // events. The wrapper's realm still owns and settles its promises.
    if let Some(target) = state
        .timeline_document
        .and_then(|document| active_animation_timing_target(runtime, document))
    {
        return Some(target);
    }
    if let Some(owner) = state.execution_owner
        && runtime.current_window_document_task_target_for_dispatch_scope(owner.dispatch_scope())
            == Some(owner)
        && runtime
            .window_document_handle_for_dispatch_scope(owner.dispatch_scope())
            .is_some_and(|document| runtime.document_is_fully_active(document))
    {
        return Some(owner);
    }
    let document = runtime.dom_host().owner_document_handle(state.target()?)?;
    active_animation_timing_target(runtime, document)
}

pub(super) fn activate_css_effect(
    runtime: &PageScriptHost,
    css_owner: WindowDocumentOwner,
    animation: &Animation,
    now: Instant,
) {
    let state = animation.borrow();
    let Some(service) = state.service_owner else {
        return;
    };
    let remote = service.owner() != css_owner;
    if remote && !state.playback.needs_timeline_service(now) {
        return;
    }
    drop(state);
    runtime
        .animation_service()
        .activate(service.owner(), animation);
    if remote {
        runtime.queue_animation_timeline_tick_for_owner(service);
    }
}

// Service routing changes at admission/target changes and Document retirement.
// It is not a new permission check on every sample; queueing and notification
// delivery still validate their exact owners at their execution boundaries.
pub(crate) fn rehome_animation_service(runtime: &PageScriptHost, animation: &Animation) {
    let service_owner = animation_service_owner(runtime, animation);
    if runtime
        .animation_service()
        .move_service_owner(animation, service_owner)
        && let Some(owner) = service_owner
    {
        runtime
            .animation_service()
            .activate(owner.owner(), animation);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
}

pub(crate) fn refresh_animation_timeline(runtime: &PageScriptHost, animation: &Animation) {
    let changed = {
        let mut state = animation.borrow_mut();
        let timeline =
            state
                .timeline_document
                .map_or(moli_animation::TimelineState::None, |document| {
                    if runtime.document_is_fully_active(document) {
                        moli_animation::TimelineState::Active
                    } else {
                        moli_animation::TimelineState::Inactive
                    }
                });
        if timeline == state.playback.timeline() {
            return;
        }
        let _ = state.playback.command(
            moli_animation::AnimationCommand::SetTimeline(timeline),
            runtime.animation_time(),
        );
        state.service_owner
    };
    if let Some(owner) = changed {
        runtime
            .animation_service()
            .activate(owner.owner(), animation);
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
}

pub(super) fn advance_active_animations(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    now: Instant,
) -> AnimationUpdates {
    let active = runtime.animation_service().active_instances(owner);
    for animation in active {
        debug_assert!(
            animation
                .borrow()
                .service_owner
                .is_some_and(|target| target.owner() == owner)
        );
        refresh_animation_timeline(runtime, &animation);
    }
    let batch = runtime.animation_service().advance(owner, now);
    if !batch.is_empty() {
        // Script can retarget an effect independently of its CSS event owner.
        runtime.invalidate_sampled_animations(
            batch
                .iter()
                .filter_map(|update| update.animation.borrow().target()),
        );
    }
    let mut updates = AnimationUpdates::default();
    for update in batch {
        let animation = update.animation;
        let (target, completed_transition) = {
            let state = animation.borrow();
            (
                state
                    .css_owner()
                    .or_else(|| state.target())
                    .unwrap_or_else(|| runtime.document_handle()),
                (state.kind == AnimationKind::CssTransition
                    && !state.playback.is_idle()
                    && state.playback.committed_phase() == AnimationPhase::After)
                    .then_some((
                        state.css.as_ref().map(|css| (css.owner, css.pseudo)),
                        state.playback.id(),
                    )),
            )
        };
        if let Some((Some((target, pseudo)), id)) = completed_transition
            && let Some(css_owner) = animation_owner_for_node(runtime, target)
            && let Some(element) = runtime
                .animation_service()
                .css_mut(css_owner)
                .elements
                .get_mut(&target)
        {
            // Record the end value before end callbacks can cause another
            // style change. The shared instance remains available to its wrapper.
            element.target_mut(pseudo).complete_transition(id);
        }
        updates.append(events::browser_animation_updates(
            &animation,
            target,
            update.events,
            now,
        ));
        let (target, id, release) = {
            let mut state = animation.borrow_mut();
            if state.playback.is_relevant(now) {
                continue;
            }
            let release = (!state.playback.is_pending()
                && !state.playback.needs_timeline_service(now))
            .then(|| {
                state
                    .playback
                    .notification(moli_animation::PlaybackNotificationKind::Release)
            });
            (state.registered_target.take(), state.playback.id(), release)
        };
        if let Some(target) = target {
            runtime
                .animation_service()
                .remove_script_reference(target, id);
        }
        if let Some(notification) = release {
            updates.notifications.push((animation, notification));
        }
    }
    updates
}

pub(crate) fn dispatch_animation_update(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    owner: WindowDocumentOwner,
    style_changed: bool,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let now = runtime.animation_time();
    let _sample = runtime.common.animation_clock.enter_script_time(now);
    let mut updates = if style_changed {
        css::reconcile_document(runtime, document, owner, now)
    } else {
        AnimationUpdates::default()
    };
    updates.append(advance_active_animations(runtime, owner, now));
    // Complete native updates before the checkpoint or any event listener.
    let dispatched =
        events::dispatch_lifecycle_events(scope, runtime_ptr, document, owner, updates);
    if style_changed {
        unsafe { &*runtime_ptr }
            .animation_service()
            .finish_style_sample(owner);
    }
    dispatched
}

pub(in crate::native_bridge) fn replace_document_owner(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    replacement: Option<WindowDocumentTaskTarget>,
) {
    let (animations, updates) = runtime
        .animation_service()
        .remove_document(owner, replacement);
    for animation in animations {
        if animation.borrow().service_owner.is_none() {
            rehome_animation_service(runtime, &animation);
        }
        refresh_animation_timeline(runtime, &animation);
    }
    if let Some(replacement) = replacement
        && !updates.is_empty()
    {
        events::queue_animation_updates(runtime, replacement.owner(), updates);
        runtime.queue_animation_timeline_tick_for_owner(replacement);
    }
}
