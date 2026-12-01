use moli_animation::{
    AdvanceMode, AnimationCommand, AnimationEvent, AnimationState, CssTime, EffectTiming, FillMode,
    PlayState, PlaybackNotificationKind,
};
use std::time::{Duration, Instant};
use std::{cell::RefCell, rc::Rc};

fn effect(now: Instant) -> AnimationState {
    AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_secs(1).into(),
            ..EffectTiming::default()
        },
    )
}

#[test]
fn reversing_running_playback_has_one_ready_completion() {
    let now = Instant::now();
    let mut state = effect(now);
    state.advance(now, AdvanceMode::Tick);
    let half = now + Duration::from_millis(500);
    let _ = state.command(AnimationCommand::Reverse, half).unwrap();
    assert!(state.is_pending());
    let events = state.advance(half, AdvanceMode::Tick);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e,
        AnimationEvent::Playback(n) if n.kind == PlaybackNotificationKind::Ready))
            .count(),
        1
    );
    assert!(!state.is_pending());
    assert!(state.advance(half, AdvanceMode::Tick).is_empty());
}

#[test]
fn pending_reverse_keeps_the_old_rate_and_ready_operation_until_commit() {
    use moli_animation::ReadyPromiseUpdate::{Pending, Unchanged};

    for (next, rate, play_state) in [
        (AnimationCommand::Play, -1.0, PlayState::Running),
        (AnimationCommand::Pause, -1.0, PlayState::Paused),
        (AnimationCommand::Reverse, 1.0, PlayState::Running),
    ] {
        let now = Instant::now();
        let mut state = effect(now);
        state.advance(now, AdvanceMode::Tick);
        let quarter = now + Duration::from_millis(250);
        assert_eq!(
            state
                .command(AnimationCommand::Reverse, quarter)
                .unwrap()
                .ready,
            Pending
        );
        let ready = state.ready_generation();
        assert_eq!(state.playback_rate(), 1.0);
        assert_eq!(state.command(next, quarter).unwrap().ready, Unchanged);
        assert!(state.is_pending());
        assert_eq!(state.ready_generation(), ready);
        assert_eq!(state.playback_rate(), 1.0);

        let half = now + Duration::from_millis(500);
        let events = state.advance(half, AdvanceMode::Tick);
        assert!(events.iter().any(|event| matches!(event,
            AnimationEvent::Playback(notification) if notification.kind == PlaybackNotificationKind::Ready
        )));
        assert_eq!(state.current_seconds(half), Some(0.5));
        assert_eq!(state.playback_rate(), rate);
        assert_eq!(state.play_state(half), play_state);
        assert!(!state.is_pending());
    }
}

#[test]
fn reverse_before_first_ready_rewinds_without_replacing_the_pending_operation() {
    use moli_animation::ReadyPromiseUpdate::{Pending, Unchanged};
    let now = Instant::now();
    let mut state = AnimationState::new(now);
    state.replace_effect(
        Some(Rc::new(RefCell::new(EffectTiming {
            duration: Duration::from_secs(1).into(),
            ..EffectTiming::default()
        }))),
        now,
    );
    assert_eq!(
        state
            .command(AnimationCommand::Play, now)
            .map(|outcome| outcome.ready),
        Ok(Pending)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Reverse, now)
            .map(|outcome| outcome.ready),
        Ok(Unchanged)
    );
    assert_eq!(state.current_seconds(now), Some(1.0));
    assert_eq!(state.playback_rate(), 1.0);
    assert_eq!(state.play_state(now), PlayState::Running);
    let events = state.advance(now, AdvanceMode::Tick);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e,
        AnimationEvent::Playback(n) if n.kind==PlaybackNotificationKind::Ready))
            .count(),
        1
    );
    assert_eq!(state.play_state(now), PlayState::Running);
    assert_eq!(
        state.current_seconds(now + Duration::from_millis(250)),
        Some(0.75)
    );
}

#[test]
fn pausing_a_detached_pending_reverse_initializes_from_the_committed_rate() {
    use moli_animation::{ReadyPromiseUpdate, TimelineState};

    for iterations in [1.0, f64::INFINITY] {
        let now = Instant::now();
        let mut state = effect(now);
        state.effect().unwrap().borrow_mut().iterations = iterations;
        let half = now + Duration::from_millis(500);
        let _ = state.command(AnimationCommand::Reverse, half).unwrap();
        let generation = state.ready_generation();
        let _ = state
            .command(AnimationCommand::SetTimeline(TimelineState::None), half)
            .unwrap();
        assert_eq!(state.current_seconds(half), None);

        let outcome = state.command(AnimationCommand::Pause, half).unwrap();
        assert_eq!(outcome.ready, ReadyPromiseUpdate::Unchanged);
        assert_eq!(state.play_state(half), PlayState::Paused);
        assert_eq!(state.current_seconds(half), Some(0.0));
        assert_eq!(state.playback_rate(), 1.0);
        assert_eq!(state.ready_generation(), generation);
        assert!(state.is_pending());
    }
}

#[test]
fn reversing_during_end_delay_keeps_the_effect_relevant() {
    let now = Instant::now();
    let mut state = effect(now);
    state.effect().unwrap().borrow_mut().end_delay = CssTime::from_seconds(0.4).unwrap();
    state.finish(now);
    let _ = state.command(AnimationCommand::Reverse, now).unwrap();
    assert_eq!(state.play_state(now), PlayState::Running);
    assert_eq!(state.playback_rate(), 1.0);
    assert!(state.is_pending());
    state.advance(now, AdvanceMode::Tick);
    assert_eq!(state.play_state(now), PlayState::Running);
    assert!(state.is_relevant(now));
    assert!(state.is_relevant(now + Duration::from_millis(500)));
    let end = now + Duration::from_millis(1400);
    state.advance(end, AdvanceMode::Tick);
    assert!(!state.is_relevant(end));
    state.effect().unwrap().borrow_mut().fill = FillMode::Backwards;
    assert!(state.is_relevant(end));
}

#[test]
fn explicit_seek_outside_the_playback_range_is_a_finished_hold() {
    for (rate, seek) in [(1.0, 2.0), (-1.0, -0.5)] {
        let now = Instant::now();
        let mut state = effect(now);
        let _ = state.command(AnimationCommand::SetRate(rate), now).unwrap();
        let _ = state.command(AnimationCommand::Seek(seek), now).unwrap();
        assert_eq!(state.current_seconds(now), Some(seek));
        state.advance(now, AdvanceMode::Tick);
        assert_eq!(state.play_state(now), PlayState::Finished);
        assert_eq!(
            state.current_seconds(now + Duration::from_secs(10)),
            Some(seek)
        );
        assert!(
            state
                .command(AnimationCommand::Reverse, now + Duration::from_secs(10))
                .is_ok()
        );
        state.advance(now + Duration::from_secs(10), AdvanceMode::Tick);
        assert!(
            (state
                .current_seconds(now + Duration::from_millis(10025))
                .unwrap()
                - (if rate > 0.0 { 1.0 } else { 0.0 } - rate * 0.025))
                .abs()
                < 1e-9
        );
    }
}

#[test]
fn extending_an_effect_preserves_the_explicit_seek_position() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(AnimationCommand::Seek(2.0), now).unwrap();
    state.advance(now, AdvanceMode::Tick);
    state.effect().unwrap().borrow_mut().duration = Duration::from_secs(3).into();
    state.advance(now, AdvanceMode::Observe);
    assert_eq!(state.current_seconds(now), Some(2.0));
    assert_eq!(state.play_state(now), PlayState::Running);
    assert_eq!(
        state.current_seconds(now + Duration::from_millis(100)),
        Some(2.1)
    );
}

#[test]
fn repeated_finished_seeks_keep_the_start_mapping_until_playback_resumes() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(AnimationCommand::Seek(1.0), now).unwrap();
    let start = state.start_millis(now);
    let _ = state.command(AnimationCommand::Seek(2.5), now).unwrap();
    assert_eq!(state.start_millis(now), start);
    assert_eq!(state.current_seconds(now), Some(2.5));

    state.effect().unwrap().borrow_mut().duration = Duration::from_secs(10).into();
    state.advance(now, AdvanceMode::Observe);
    assert_eq!(state.current_seconds(now), Some(1.0));
    assert_eq!(state.play_state(now), PlayState::Running);

    let later = now + Duration::from_secs(10);
    state.advance(later, AdvanceMode::Tick);
    let _ = state.command(AnimationCommand::Seek(12.0), later).unwrap();
    assert_eq!(state.start_millis(now), start);
    let _ = state.command(AnimationCommand::Seek(5.0), later).unwrap();
    assert_eq!(state.current_seconds(later), Some(5.0));
    assert_eq!(state.play_state(later), PlayState::Running);
}

#[test]
fn seeking_past_the_end_before_ready_preserves_the_authors_hold() {
    let now = Instant::now();
    let mut state = AnimationState::new(now);
    state.replace_effect(
        Some(Rc::new(RefCell::new(EffectTiming {
            duration: Duration::from_secs(1).into(),
            ..EffectTiming::default()
        }))),
        now,
    );
    let _ = state.command(AnimationCommand::Play, now).unwrap();
    let _ = state.command(AnimationCommand::Seek(2.0), now).unwrap();
    state.advance(now, AdvanceMode::Tick);
    assert_eq!(
        state.current_seconds(now + Duration::from_secs(10)),
        Some(2.0)
    );
    assert_eq!(state.play_state(now), PlayState::Finished);
}

#[test]
fn extending_a_naturally_finished_effect_keeps_its_start_time_mapping() {
    let now = Instant::now();
    let mut state = effect(now);
    state.advance(now + Duration::from_secs(1), AdvanceMode::Tick);
    assert_eq!(
        state.current_seconds(now + Duration::from_secs(2)),
        Some(1.0)
    );
    state.effect().unwrap().borrow_mut().duration = Duration::from_secs(3).into();
    state.advance(now + Duration::from_secs(2), AdvanceMode::Observe);
    assert_eq!(
        state.current_seconds(now + Duration::from_secs(2)),
        Some(2.0)
    );
    assert_eq!(
        state.play_state(now + Duration::from_secs(2)),
        PlayState::Running
    );
}

#[test]
fn ready_promise_updates_follow_pending_operation_transitions() {
    use moli_animation::ReadyPromiseUpdate::{Pending, Reject, Resolve, Unchanged};
    let now = Instant::now();
    let mut state = effect(now);
    state.pause(now);
    assert!(state.commit_pending(now));
    assert_eq!(
        state
            .command(AnimationCommand::Play, now)
            .map(|outcome| outcome.ready),
        Ok(Pending)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Reverse, now)
            .map(|outcome| outcome.ready),
        Ok(Unchanged)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Pause, now)
            .map(|outcome| outcome.ready),
        Ok(Unchanged)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Play, now)
            .map(|outcome| outcome.ready),
        Ok(Unchanged)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Finish, now)
            .map(|outcome| outcome.ready),
        Ok(Resolve)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Reverse, now)
            .map(|outcome| outcome.ready),
        Ok(Pending)
    );
    assert_eq!(
        state
            .command(AnimationCommand::Cancel, now)
            .map(|outcome| outcome.ready),
        Ok(Reject)
    );
}

#[test]
fn same_direction_rate_change_preserves_the_finished_start_mapping() {
    let now = Instant::now();
    for explicit_finish in [false, true] {
        let mut state = effect(now);
        let finished_at = if explicit_finish {
            let _ = state.command(AnimationCommand::Finish, now).unwrap();
            now
        } else {
            now + Duration::from_secs(1)
        };
        let start = state.start_millis(now);
        let _ = state
            .command(AnimationCommand::SetRate(2.0), finished_at)
            .unwrap();
        assert_eq!(state.play_state(finished_at), PlayState::Finished);
        assert_eq!(state.start_millis(now), start);
        assert_eq!(state.current_seconds(finished_at), Some(1.0));

        state.effect().unwrap().borrow_mut().duration = Duration::from_secs(10).into();
        assert_eq!(state.current_seconds(finished_at), Some(2.0));
    }
}

#[test]
fn zero_rate_keeps_an_out_of_range_seek_without_finishing() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(AnimationCommand::SetRate(0.0), now).unwrap();
    let _ = state.command(AnimationCommand::Seek(2.0), now).unwrap();
    state.advance(now, AdvanceMode::Tick);
    assert_eq!(
        state.current_seconds(now + Duration::from_secs(10)),
        Some(2.0)
    );
    assert_eq!(state.play_state(now), PlayState::Running);
    assert_eq!(state.next_deadline(now), None);
}

#[test]
fn rejected_reverse_does_not_invalidate_existing_notification_generations() {
    let now = Instant::now();
    let mut state = AnimationState::new(now);
    state.replace_effect(
        Some(Rc::new(RefCell::new(EffectTiming {
            duration: moli_animation::EffectDuration::Infinite,
            ..EffectTiming::default()
        }))),
        now,
    );
    let before = state.notification(PlaybackNotificationKind::Ready);
    assert!(state.command(AnimationCommand::Reverse, now).is_err());
    assert!(state.accepts(before));
    assert!(!state.is_pending());
    assert!(state.is_idle());
    assert_eq!(state.playback_rate(), 1.0);
}

#[test]
fn a_delayed_finish_cannot_settle_a_later_finished_promise() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(AnimationCommand::Finish, now).unwrap();
    let finish = state
        .advance(now, AdvanceMode::Observe)
        .into_iter()
        .find_map(|e| match e {
            AnimationEvent::Playback(n) if n.kind == PlaybackNotificationKind::Finish => Some(n),
            _ => None,
        })
        .unwrap();
    assert!(state.accepts(finish));
    let _ = state.command(AnimationCommand::Pause, now).unwrap();
    state.advance(now, AdvanceMode::Observe);
    let _ = state.command(AnimationCommand::Seek(0.1), now).unwrap();
    state.advance(now, AdvanceMode::Observe);
    assert!(!state.accepts(finish));
    assert_eq!(state.play_state(now), PlayState::Paused);
    assert_eq!(state.current_seconds(now), Some(0.1));
}

#[test]
fn setting_start_time_completes_pending_play_without_an_active_timeline() {
    use moli_animation::ReadyPromiseUpdate::{Pending, Resolve};
    for seconds in [Some(0.0), None] {
        let now = Instant::now();
        let mut state = effect(now);
        state.pause(now);
        assert!(state.commit_pending(now));
        let _ = state
            .command(
                AnimationCommand::SetTimeline(moli_animation::TimelineState::None),
                now,
            )
            .unwrap();
        assert_eq!(
            state
                .command(AnimationCommand::Play, now)
                .map(|outcome| outcome.ready),
            Ok(Pending)
        );
        assert_eq!(
            state
                .command(
                    AnimationCommand::SetStartTime {
                        origin: now,
                        seconds
                    },
                    now
                )
                .map(|outcome| outcome.ready),
            Ok(Resolve)
        );
        assert!(!state.is_pending());
        assert!(!state.advance(now+Duration::from_secs(10),AdvanceMode::Tick).iter().any(|e|
            matches!(e,AnimationEvent::Playback(n) if n.kind==PlaybackNotificationKind::Ready)));
    }
}

#[test]
fn detaching_a_timeline_preserves_start_mapping_and_authored_pause() {
    let now = Instant::now();
    for paused in [false, true] {
        let mut state = effect(now);
        let _ = state.command(AnimationCommand::Seek(0.5), now).unwrap();
        if paused {
            let _ = state.command(AnimationCommand::Pause, now).unwrap();
            assert!(state.commit_pending(now));
        }
        let start = state.start_millis(now);
        let _ = state
            .command(
                AnimationCommand::SetTimeline(moli_animation::TimelineState::None),
                now,
            )
            .unwrap();
        assert_eq!(
            state.play_state(now),
            if paused {
                PlayState::Paused
            } else {
                PlayState::Running
            }
        );
        assert_eq!(state.current_seconds(now), paused.then_some(0.5));
        assert_eq!(state.start_millis(now), start);
        assert_eq!(state.next_deadline(now), None);
        assert!(!state.needs_timeline_service(now));
        let _ = state
            .command(
                AnimationCommand::SetTimeline(moli_animation::TimelineState::Active),
                now + Duration::from_millis(100),
            )
            .unwrap();
        assert_eq!(
            state.current_seconds(now + Duration::from_millis(100)),
            Some(if paused { 0.5 } else { 0.6 })
        );
        assert_eq!(state.start_millis(now), start);
    }
}

#[test]
fn a_start_time_on_an_inactive_timeline_can_be_resolved_without_a_current_time() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state
        .command(
            AnimationCommand::SetTimeline(moli_animation::TimelineState::None),
            now,
        )
        .unwrap();
    let _ = state
        .command(
            AnimationCommand::SetStartTime {
                origin: now,
                seconds: Some(0.0),
            },
            now,
        )
        .unwrap();
    assert_eq!(state.current_seconds(now), None);
    assert_eq!(state.start_millis(now), Some(0.0));
    assert_eq!(state.play_state(now), PlayState::Running);
    assert_eq!(state.progress(now), None);
    assert_eq!(state.next_deadline(now), None);
}

#[test]
fn explicitly_seeking_an_inactive_timeline_establishes_a_paused_hold() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state
        .command(
            AnimationCommand::SetTimeline(moli_animation::TimelineState::None),
            now,
        )
        .unwrap();
    assert_eq!(state.current_seconds(now), None);
    let _ = state.command(AnimationCommand::Seek(0.3), now).unwrap();
    assert_eq!(state.current_seconds(now), Some(0.3));
    assert_eq!(state.start_millis(now), None);
    assert_eq!(state.play_state(now), PlayState::Paused);
    let later = now + Duration::from_millis(100);
    let _ = state
        .command(
            AnimationCommand::SetTimeline(moli_animation::TimelineState::Active),
            later,
        )
        .unwrap();
    assert_eq!(state.current_seconds(later), Some(0.3));
    assert_eq!(state.play_state(later), PlayState::Paused);
}

#[test]
fn finish_notification_can_commit_once_per_finished_state() {
    for synchronous in [false, true] {
        let now = Instant::now();
        let mut state = effect(now);
        let _ = state
            .command(
                if synchronous {
                    AnimationCommand::Finish
                } else {
                    AnimationCommand::Seek(1.0)
                },
                now,
            )
            .unwrap();
        let notification = state
            .advance(now, AdvanceMode::Observe)
            .into_iter()
            .find_map(|event| match event {
                AnimationEvent::Playback(notification)
                    if notification.kind == PlaybackNotificationKind::Finish =>
                {
                    Some(notification)
                }
                _ => None,
            })
            .unwrap();
        assert!(state.finish_notification_is_pending(now));
        assert!(state.commit_finish_notification(now));
        assert!(!state.commit_finish_notification(now));
        let _ = state.command(AnimationCommand::Pause, now).unwrap();
        state.advance(now, AdvanceMode::Observe);
        let _ = state.command(AnimationCommand::Seek(0.1), now).unwrap();
        state.advance(now, AdvanceMode::Observe);
        assert!(!state.accepts(notification));
        assert!(!state.commit_finish_notification(now));
        assert!(!state.finish_notification_committed());
    }
}

#[test]
fn finishing_without_a_timeline_establishes_a_hold_without_finish_notification() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state
        .command(
            AnimationCommand::SetTimeline(moli_animation::TimelineState::None),
            now,
        )
        .unwrap();
    let _ = state.command(AnimationCommand::Finish, now).unwrap();
    assert_eq!(state.current_seconds(now), Some(1.0));
    assert_eq!(state.start_millis(now), None);
    assert_eq!(state.play_state(now), PlayState::Paused);
    assert!(!state.advance(now, AdvanceMode::Observe).iter().any(|event|
        matches!(event, AnimationEvent::Playback(notification) if notification.kind == PlaybackNotificationKind::Finish)));
    assert_eq!(state.next_deadline(now), None);
}
