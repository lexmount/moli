use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, node_runtime_and_handle_from_object_or_detached};

const PENDING_PLAYBACK_RATE_SLOT: &str = "__moliAnimationPendingPlaybackRate";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingTask {
    Play,
    Pause,
}

pub(super) enum ClockChange {
    Seek { time: Option<f64> },
    Timeline { previous_time: Option<f64> },
}

pub(super) fn pending_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<PendingTask> {
    match animation_time_slot(scope, animation, ANIMATION_PENDING_TASK_SLOT) {
        Some(1.0) => Some(PendingTask::Play),
        Some(2.0) => Some(PendingTask::Pause),
        _ => None,
    }
}

fn set_pending_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    task: Option<PendingTask>,
) {
    let value = match task {
        Some(PendingTask::Play) => v8::Integer::new(scope, 1).into(),
        Some(PendingTask::Pause) => v8::Integer::new(scope, 2).into(),
        None => v8::null(scope).into(),
    };
    set_private_value(scope, animation, ANIMATION_PENDING_TASK_SLOT, value);
    element_registry::set_pending_membership(scope, animation, task.is_some());
}

fn pending_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    animation_time_slot(scope, animation, PENDING_PLAYBACK_RATE_SLOT)
}

pub(super) fn clear_pending_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    set_private_value(
        scope,
        animation,
        PENDING_PLAYBACK_RATE_SLOT,
        v8::null(scope).into(),
    );
}

pub(super) fn apply_pending_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if let Some(rate) = pending_rate(scope, animation) {
        set_private_value(
            scope,
            animation,
            ANIMATION_PLAYBACK_RATE_SLOT,
            v8::Number::new(scope, rate).into(),
        );
        clear_pending_rate(scope, animation);
    }
}

pub(super) fn effective_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> f64 {
    pending_rate(scope, animation).unwrap_or_else(|| animation_playback_rate(scope, animation))
}

pub(crate) fn animation_playback_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let timeline = get_private_object(scope, animation, ANIMATION_TIMELINE_SLOT)?;
    timeline::timeline_document(scope, timeline)
}

fn effect_target_can_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(target) = element_registry::effect_target(scope, animation) else {
        return true;
    };
    let Ok((host_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, target)
    else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    let Some(document) = host.dom_host().owner_document_handle(handle) else {
        return false;
    };
    host.owner_dispatch_scope_for_node(document)
        .is_some_and(|dispatch| {
            host.window_document_handle_for_dispatch_scope(dispatch) == Some(document)
        })
}

fn schedule_frame<'s>(scope: &mut v8::PinScope<'s, '_>, animation: v8::Local<'s, v8::Object>) {
    if pending_task(scope, animation).is_some() && !effect_target_can_render(scope, animation) {
        return;
    }
    if let Some((host, document)) = animation_playback_document(scope, animation) {
        unsafe { &mut *host }.queue_script_animation_frame(scope, document, animation);
    }
}

pub(super) fn schedule_if_needed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if pending_task(scope, animation).is_some()
        || (get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_none()
            && clock_needs_frame(scope, animation))
    {
        schedule_frame(scope, animation);
    }
}

pub(super) fn remove_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if let Some((host, _)) = animation_playback_document(scope, animation) {
        let order = animation_creation_order(scope, animation);
        unsafe { &mut *host }.remove_script_animation_frame(order);
    }
}

fn queue_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    task: PendingTask,
) {
    if pending_task(scope, animation).is_none() {
        AnimationPromise::Ready.replace(scope, animation);
    }
    set_pending_task(scope, animation, Some(task));
}

pub(super) fn complete_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) {
    if pending_task(scope, animation).is_some() {
        set_pending_task(scope, animation, None);
        AnimationPromise::Ready.resolve(scope, animation);
    }
}

pub(super) fn cancel_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    apply_pending_rate(scope, animation);
    remove_frame(scope, animation);
    if pending_task(scope, animation).is_none() {
        return false;
    }
    set_pending_task(scope, animation, None);
    AnimationPromise::Ready.reject_for_cancel(scope, animation);
    AnimationPromise::Ready.replace(scope, animation);
    true
}

pub(super) fn play<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    auto_rewind: bool,
) -> Result<(), &'static str> {
    play_with_rate(scope, animation, None, auto_rewind)
}

pub(super) fn reverse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Result<(), &'static str> {
    if timeline_time(scope, animation).is_none() {
        return Err("The animation timeline is inactive.");
    }
    let rate = effective_rate(scope, animation);
    let reversed_rate = if rate == 0.0 { rate } else { -rate };
    play_with_rate(scope, animation, Some(reversed_rate), true)
}

fn play_with_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    new_rate: Option<f64>,
    auto_rewind: bool,
) -> Result<(), &'static str> {
    let rate = new_rate.unwrap_or_else(|| effective_rate(scope, animation));
    let current = read_animation_current_time(scope, animation);
    let seek = if auto_rewind {
        let end = animation_end_time(scope, animation);
        match current {
            time if rate < 0.0 && time.is_none_or(|time| time <= 0.0 || time > end) => Some(end),
            time if rate > 0.0 && time.is_none_or(|time| time < 0.0 || time >= end) => Some(0.0),
            None => Some(0.0),
            _ => None,
        }
    } else {
        (current.is_none() && animation_start_time(scope, animation).is_none()).then_some(0.0)
    };
    if seek.is_some_and(|time| !time.is_finite()) {
        return Err("An animation cannot start at an infinite time.");
    }
    if seek.is_none()
        && new_rate.is_none()
        && animation_play_state(scope, animation) == "running"
        && pending_task(scope, animation).is_none()
        && pending_rate(scope, animation).is_none()
        && animation_start_time(scope, animation).is_some()
    {
        return Ok(());
    }
    if let Some(rate) = new_rate {
        set_private_value(
            scope,
            animation,
            PENDING_PLAYBACK_RATE_SLOT,
            v8::Number::new(scope, rate).into(),
        );
    }
    if let Some(time) = seek {
        set_animation_clock(scope, animation, None, Some(time));
        take_css_animation_seek_time(scope, animation);
    }
    if get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_none() {
        apply_animation_effect_style(scope, animation);
    }
    if script_keyframe_effect(scope, animation).is_some() {
        element_registry::register(scope, animation);
    }
    queue_task(scope, animation, PendingTask::Play);
    refresh_play_state(scope, animation);
    Ok(())
}

pub(super) fn pause<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Result<(), &'static str> {
    if animation_play_state(scope, animation) == "paused" {
        return Ok(());
    }
    if read_animation_current_time(scope, animation).is_none() {
        let time = if effective_rate(scope, animation) < 0.0 {
            animation_end_time(scope, animation)
        } else {
            0.0
        };
        if !time.is_finite() {
            return Err("An animation cannot pause at an infinite time.");
        }
        set_animation_clock(scope, animation, None, Some(time));
    }
    set_animation_play_state(scope, animation, "paused");
    if script_keyframe_effect(scope, animation).is_some() {
        element_registry::register(scope, animation);
    }
    queue_task(scope, animation, PendingTask::Pause);
    Ok(())
}

pub(super) fn update_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    rate: f64,
) {
    let pending = pending_task(scope, animation);
    if pending.is_some()
        || (animation_play_state(scope, animation) == "running"
            && read_animation_current_time(scope, animation).is_some())
    {
        set_private_value(
            scope,
            animation,
            PENDING_PLAYBACK_RATE_SLOT,
            v8::Number::new(scope, rate).into(),
        );
        if pending.is_none() {
            queue_task(scope, animation, PendingTask::Play);
        }
        refresh_play_state(scope, animation);
        schedule_if_needed(scope, animation);
        return;
    }
    set_animation_playback_rate(scope, animation, rate);
}

pub(super) fn update_finished_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    change: ClockChange,
) {
    let rate = animation_playback_rate(scope, animation);
    if rate != 0.0
        && pending_task(scope, animation).is_none()
        && let Some(start) = animation_start_time(scope, animation)
        && let Some(now) = timeline_time(scope, animation)
    {
        let hold = animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT);
        let time = match change {
            ClockChange::Seek { time } => time.or(hold).unwrap_or((now - start) * rate),
            ClockChange::Timeline { .. } => (now - start) * rate,
        };
        if let Some(limit) = reached_animation_finish_limit(scope, animation, time) {
            let finished_time = match change {
                ClockChange::Seek { .. } => time,
                ClockChange::Timeline { previous_time } => {
                    let previous = previous_time.unwrap_or(limit);
                    if rate > 0.0 {
                        previous.max(limit)
                    } else {
                        previous.min(limit)
                    }
                }
            };
            set_animation_clock(scope, animation, Some(start), Some(finished_time));
        } else {
            if matches!(change, ClockChange::Timeline { .. }) {
                take_css_animation_seek_time(scope, animation);
            }
            if let Some(hold) = hold {
                let start = match change {
                    ClockChange::Seek { .. } => now - hold / rate,
                    ClockChange::Timeline { .. } => start,
                };
                set_animation_clock(scope, animation, Some(start), None);
            }
        }
    }
    refresh_play_state(scope, animation);
}

fn refresh_play_state<'s>(scope: &mut v8::PinScope<'s, '_>, animation: v8::Local<'s, v8::Object>) {
    let start = animation_start_time(scope, animation);
    let current = read_animation_current_time(scope, animation);
    let pending = pending_task(scope, animation);
    let rate = effective_rate(scope, animation);
    let state = if start.is_none() && current.is_none() && pending.is_none() {
        "idle"
    } else if pending == Some(PendingTask::Pause) || (start.is_none() && pending.is_none()) {
        "paused"
    } else if !(pending == Some(PendingTask::Play)
        && get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some())
        && current.is_some_and(|time| {
            (rate < 0.0 && time <= 0.0)
                || (rate > 0.0 && time >= animation_end_time(scope, animation))
        })
    {
        "finished"
    } else {
        "running"
    };
    if state == "finished" {
        if let Some(token) = mark_animation_finished(scope, animation) {
            queue_animation_finish_microtask(scope, animation, token);
        }
    } else if animation_play_state(scope, animation) != state {
        set_animation_play_state(scope, animation, state);
        if state == "idle" {
            element_registry::unregister(scope, animation);
        } else if script_keyframe_effect(scope, animation).is_some() {
            element_registry::register(scope, animation);
        }
    }
}

fn sample_pending_clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    task: PendingTask,
    now: f64,
) -> f64 {
    let time = read_animation_current_time(scope, animation).unwrap_or(0.0);
    apply_pending_rate(scope, animation);
    match task {
        PendingTask::Play => start_animation_clock(scope, animation, now, time),
        PendingTask::Pause => set_animation_clock(scope, animation, None, Some(time)),
    }
    take_css_animation_seek_time(scope, animation);
    time
}

pub(super) fn sample_css_pending_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    now: f64,
) {
    if let Some(task) = pending_task(scope, animation)
        && effect_target_can_render(scope, animation)
    {
        sample_pending_clock(scope, animation, task, now);
        set_pending_task(scope, animation, None);
        // Publish the CSS rendering sample before resolving a promise that can
        // synchronously read an author-defined then property on the animation.
        AnimationPromise::Ready.enqueue_resolution(scope, animation);
    }
}

pub(crate) fn sample_script_animation_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(now) = timeline_time(scope, animation) else {
        return false;
    };
    let css_animation = get_private_object(scope, animation, CSS_ANIMATION_TARGET_SLOT).is_some();
    if let Some(task) = pending_task(scope, animation) {
        if !effect_target_can_render(scope, animation) {
            return false;
        }
        let was_held = animation_time_slot(scope, animation, ANIMATION_HOLD_TIME_SLOT).is_some();
        let time = sample_pending_clock(scope, animation, task, now);
        // Preserve an exact seek beyond the end when the start time resolves.
        let finish_token = if task == PendingTask::Play
            && was_held
            && !css_animation
            && reached_animation_finish_limit(scope, animation, time).is_some()
        {
            let start = animation_start_time(scope, animation);
            finish_animation_clock(scope, animation, start, time)
        } else {
            None
        };
        request_css_animation_sample(scope, animation);
        complete_task(scope, animation);
        if let Some(token) = finish_token {
            queue_animation_finish_microtask(scope, animation, token);
        }
        if !css_animation {
            refresh_play_state(scope, animation);
        }
    }

    if css_animation || !clock_needs_frame(scope, animation) {
        return false;
    }
    if let Some(time) = read_animation_current_time(scope, animation)
        && let Some(limit) = reached_animation_finish_limit(scope, animation, time)
    {
        let start = animation_start_time(scope, animation);
        if let Some(token) = finish_animation_clock(scope, animation, start, limit) {
            queue_animation_finish_microtask(scope, animation, token);
        }
        return false;
    }
    true
}

fn clock_needs_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> bool {
    pending_task(scope, animation).is_some()
        || (animation_play_state(scope, animation) == "running"
            && animation_playback_rate(scope, animation) != 0.0
            && animation_start_time(scope, animation).is_some())
}
