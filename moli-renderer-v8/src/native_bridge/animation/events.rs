use super::service;
use crate::{
    animation_model::{
        Animation, AnimationKind, AnimationUpdates, CssLifecycleEvent, PlaybackEventKind,
        QueuedAnimationEvent,
    },
    document_runtime::{DomHandle, EventTargetHandle},
    native_bridge::{
        PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget,
        element::dispatch_public_event,
    },
};
use std::time::Instant;

fn lifecycle_owner_is_current(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    owner: WindowDocumentOwner,
) -> bool {
    unsafe { &*runtime_ptr }
        .current_window_document_task_target(scope)
        .map(|target| target.owner())
        == Some(owner)
}

fn requeue_after_document_open(
    runtime: &PageScriptHost,
    document: DomHandle,
    previous: WindowDocumentOwner,
    mut updates: AnimationUpdates,
) {
    let Some(target) = service::animation_task_target(runtime, document) else {
        return;
    };
    if target.owner() == previous || runtime.input_document_for_owner(target) != Some(document) {
        return;
    }
    // A listener can open the same Document after dispatch has taken the
    // batch from the service. Carry forward only the surviving playback work.
    updates.retain_script_playback();
    if !updates.is_empty() {
        queue_animation_updates(runtime, target.owner(), updates);
        runtime.queue_animation_timeline_tick_for_owner(target);
    }
}

pub(super) fn queue_animation_updates(
    runtime: &PageScriptHost,
    owner: WindowDocumentOwner,
    updates: AnimationUpdates,
) {
    let state = runtime.animation_service();
    let mut local_notifications = updates.notifications;
    local_notifications.retain(|(animation, notification)| {
        let service = animation.borrow().service_owner;
        let Some(service) = service.filter(|target| target.owner() != owner) else {
            return true;
        };
        state.enqueue_notifications(service.owner(), [(animation.clone(), *notification)]);
        runtime.queue_animation_timeline_tick_for_owner(service);
        false
    });
    if !local_notifications.is_empty() {
        state.enqueue_notifications(owner, local_notifications);
    }
    for event in updates.events {
        let target = match &event.payload {
            CssLifecycleEvent::Playback(playback) => playback
                .timing_document
                .and_then(|document| service::active_animation_timing_target(runtime, document)),
            _ => service::animation_task_target(runtime, event.target),
        };
        let redirected = target.filter(|destination| destination.owner() != owner);
        let destination = redirected.map_or(owner, WindowDocumentTaskTarget::owner);
        state.enqueue_event(destination, event);
        if let Some(destination) = redirected {
            runtime.queue_animation_timeline_tick_for_owner(destination);
        }
    }
}

pub(crate) fn queue_animation_finish_event(
    runtime: &PageScriptHost,
    animation: &Animation,
    now: Instant,
) {
    let event = QueuedAnimationEvent::playback(
        animation,
        runtime.document_handle(),
        PlaybackEventKind::Finish,
        now,
    );
    let timing_document = animation.borrow().timeline_document;
    let Some(owner) = timing_document
        .and_then(|document| service::active_animation_timing_target(runtime, document))
        .or_else(|| service::animation_event_target(runtime, animation).map(|(owner, _)| owner))
    else {
        return;
    };
    let collecting_events = runtime
        .animation_service()
        .enqueue_event(owner.owner(), event);
    // A finish committed by this batch's checkpoint already has a consumer.
    if !collecting_events {
        runtime.queue_animation_timeline_tick_for_owner(owner);
    }
}

/// Adapt core updates to Document events and promise notification work.
pub(super) fn browser_animation_updates(
    animation: &Animation,
    target: DomHandle,
    records: Vec<moli_animation::AnimationEvent>,
    now: Instant,
) -> AnimationUpdates {
    use moli_animation::{AnimationEvent, PhaseEvent, PlaybackNotificationKind};
    let mut updates = AnimationUpdates::default();
    let instance = animation.borrow();
    for record in records {
        let (payload, scheduled_time) = match record {
            AnimationEvent::Run { elapsed }
                if instance.css.is_some() && instance.kind == AnimationKind::CssTransition =>
            {
                (
                    CssLifecycleEvent::Transition("transitionrun", instance.name.clone(), elapsed),
                    instance.playback.instant_at(0.0),
                )
            }
            AnimationEvent::Iteration { elapsed }
                if instance.css.is_some() && instance.kind == AnimationKind::CssAnimation =>
            {
                (
                    CssLifecycleEvent::Animation(
                        "animationiteration",
                        instance.name.clone(),
                        elapsed,
                    ),
                    instance.playback.effect_event_instant(elapsed),
                )
            }
            AnimationEvent::Playback(notification) => {
                updates
                    .notifications
                    .push((animation.clone(), notification));
                if notification.kind == PlaybackNotificationKind::Cancel {
                    updates.events.push(QueuedAnimationEvent::playback(
                        animation,
                        target,
                        PlaybackEventKind::Cancel,
                        now,
                    ));
                }
                continue;
            }
            AnimationEvent::Phase { kind, elapsed } if instance.css.is_some() => {
                let payload = match instance.kind {
                    AnimationKind::CssAnimation => CssLifecycleEvent::Animation(
                        match kind {
                            PhaseEvent::Start => "animationstart",
                            PhaseEvent::End => "animationend",
                            PhaseEvent::Cancel => "animationcancel",
                        },
                        instance.name.clone(),
                        elapsed,
                    ),
                    AnimationKind::CssTransition => CssLifecycleEvent::Transition(
                        match kind {
                            PhaseEvent::Start => "transitionstart",
                            PhaseEvent::End => "transitionend",
                            PhaseEvent::Cancel => "transitioncancel",
                        },
                        instance.name.clone(),
                        elapsed,
                    ),
                    AnimationKind::Script => continue,
                };
                let scheduled_time = match kind {
                    PhaseEvent::Cancel => instance.playback.timeline_attached().then_some(now),
                    _ => instance.playback.effect_event_instant(elapsed),
                };
                (payload, scheduled_time)
            }
            _ => continue,
        };
        updates.events.push(QueuedAnimationEvent {
            target,
            scheduled_time,
            order: instance.composite_order(),
            payload,
        });
    }
    updates
}

pub(super) fn observe_animation_phase(
    animation: &Animation,
    target: DomHandle,
    now: Instant,
) -> AnimationUpdates {
    let records = animation
        .borrow_mut()
        .playback
        .advance(now, moli_animation::AdvanceMode::Observe);
    browser_animation_updates(animation, target, records, now)
}

pub(super) fn cancel_css_animation(
    animation: &Animation,
    target: DomHandle,
    now: Instant,
) -> AnimationUpdates {
    animation.borrow_mut().playback.cancel(now);
    let updates = observe_animation_phase(animation, target, now);
    animation.borrow_mut().disassociate_css();
    updates
}

pub(super) fn dispatch_lifecycle_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    owner: WindowDocumentOwner,
    updates: AnimationUpdates,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    queue_animation_updates(runtime, owner, updates);
    let notifications = runtime.animation_service().begin_collecting_events(owner);
    let published = !notifications.is_empty();
    let mut notifications = notifications.into_iter();
    while let Some((animation, notification)) = notifications.next() {
        if !lifecycle_owner_is_current(scope, runtime_ptr, owner) {
            requeue_after_document_open(
                unsafe { &*runtime_ptr },
                document_handle,
                owner,
                AnimationUpdates {
                    notifications: std::iter::once((animation, notification))
                        .chain(notifications)
                        .collect(),
                    ..Default::default()
                },
            );
            break;
        }
        crate::context_bootstrap::publish_animation_playback(
            scope,
            unsafe { &*runtime_ptr },
            &animation,
            notification,
        );
    }
    if published && lifecycle_owner_is_current(scope, runtime_ptr, owner) {
        crate::script_execution::perform_animation_microtask_checkpoint(scope);
    }
    // Promise reactions can enqueue playback events for this rendering
    // opportunity. Dispatch owns only the batch after that checkpoint.
    let runtime = unsafe { &*runtime_ptr };
    let mut events = runtime.animation_service().finish_collecting_events(owner);
    if !lifecycle_owner_is_current(scope, runtime_ptr, owner) {
        return false;
    }
    events.sort_by(|a, b| {
        a.scheduled_time
            .cmp(&b.scheduled_time)
            .then_with(|| a.order.compare(b.order, runtime.dom_host()))
    });
    let mut dispatched = false;
    let mut events = events.into_iter();
    while let Some(event) = events.next() {
        if !lifecycle_owner_is_current(scope, runtime_ptr, owner) {
            requeue_after_document_open(
                unsafe { &*runtime_ptr },
                document_handle,
                owner,
                AnimationUpdates {
                    events: std::iter::once(event).chain(events).collect(),
                    ..Default::default()
                },
            );
            break;
        }
        let QueuedAnimationEvent {
            target: handle,
            payload: event,
            ..
        } = event;
        if !matches!(&event, CssLifecycleEvent::Playback(..))
            && unsafe { &*runtime_ptr }
                .dom_host()
                .owner_document_handle(handle)
                != Some(document_handle)
        {
            continue;
        }
        if let CssLifecycleEvent::Playback(playback) = &event {
            crate::context_bootstrap::dispatch_animation_playback(scope, playback);
            continue;
        }
        let target =
            crate::host::event_target_value(scope, runtime_ptr, EventTargetHandle::Node(handle))
                .unwrap_or_else(|_| v8::undefined(scope).into());
        let event = match event {
            CssLifecycleEvent::Playback(..) => unreachable!("playback notifications handled above"),
            CssLifecycleEvent::Animation(kind, name, elapsed) => {
                crate::host::create_animation_event(
                    scope, kind, &name, elapsed, target, true, false,
                )
            }
            CssLifecycleEvent::Transition(kind, property, elapsed) => {
                crate::host::create_transition_event(
                    scope, kind, &property, elapsed, target, true, false,
                )
            }
        };
        if let Ok(event) = event {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
            dispatched = true;
        }
    }
    dispatched
}
