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

fn current_lifecycle_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) -> Option<WindowDocumentTaskTarget> {
    let runtime = unsafe { &*runtime_ptr };
    let target = runtime.current_window_document_task_target(scope)?;
    (runtime.input_document_for_owner(target) == Some(document)).then_some(target)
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
    // Capture exposed ready resolvers before publishing any notification.
    // Promise assimilation can run author code and replace another resolver.
    let publications = notifications
        .into_iter()
        .map(|(animation, notification)| {
            crate::context_bootstrap::PlaybackNotificationPublication::prepare(
                scope,
                animation,
                notification,
            )
        })
        .collect::<Vec<_>>();
    // Resolving a Promise can synchronously open the same Document. Keep its
    // current batch and let publication validate the remaining work.
    for publication in publications {
        if current_lifecycle_target(scope, runtime_ptr, document_handle).is_none() {
            break;
        }
        publication.publish(scope, unsafe { &*runtime_ptr });
    }
    if published
        && current_lifecycle_target(scope, runtime_ptr, document_handle).is_some()
        && crate::script_execution::perform_animation_microtask_checkpoint(scope).is_err()
    {
        unsafe { &*runtime_ptr }
            .animation_service()
            .finish_collecting_events(owner);
        return false;
    }
    // Promise reactions can enqueue playback events for this rendering
    // opportunity. Dispatch owns only the batch after that checkpoint.
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) = current_lifecycle_target(scope, runtime_ptr, document_handle) else {
        runtime.animation_service().finish_collecting_events(owner);
        return false;
    };
    let batch_owner = target.owner();
    let mut events = runtime
        .animation_service()
        .finish_collecting_events(batch_owner);
    events.sort_by(|a, b| {
        a.scheduled_time
            .cmp(&b.scheduled_time)
            .then_with(|| a.order.compare(b.order, runtime.dom_host()))
    });
    let mut dispatched = false;
    for event in events {
        let Some(target) = current_lifecycle_target(scope, runtime_ptr, document_handle) else {
            break;
        };
        let QueuedAnimationEvent {
            target: handle,
            payload: event,
            order,
            ..
        } = event;
        // Opening the same Document leaves this sorted playback batch in
        // progress. Events for the replacement DOM enter a later batch.
        if let CssLifecycleEvent::Playback(playback) = &event {
            crate::context_bootstrap::dispatch_animation_playback(scope, playback);
            continue;
        }
        if target.owner() != batch_owner
            || unsafe { &*runtime_ptr }
                .dom_host()
                .owner_document_handle(handle)
                != Some(document_handle)
        {
            continue;
        }
        let target =
            crate::host::event_target_value(scope, runtime_ptr, EventTargetHandle::Node(handle))
                .unwrap_or_else(|_| v8::undefined(scope).into());
        let event = match event {
            CssLifecycleEvent::Playback(..) => unreachable!("playback notifications handled above"),
            CssLifecycleEvent::Animation(kind, name, elapsed) => {
                crate::host::create_animation_event(
                    scope,
                    kind,
                    &name,
                    elapsed,
                    order.pseudo.selector(),
                    target,
                )
            }
            CssLifecycleEvent::Transition(kind, property, elapsed) => {
                crate::host::create_transition_event(
                    scope,
                    kind,
                    &property,
                    elapsed,
                    order.pseudo.selector(),
                    target,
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
