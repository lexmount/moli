use moli_animation::{
    AdvanceMode, AnimationCommand as Command, AnimationEngine, AnimationEvent, AnimationId,
    AnimationState, EffectTiming, FinishedPromiseUpdate as Finished, PlayState,
    PlaybackNotificationKind, ReadyPromiseUpdate as Ready,
};
use std::time::{Duration, Instant};
use std::{cell::RefCell, rc::Rc};

fn effect(now: Instant) -> AnimationState {
    let mut state = AnimationState::new(now);
    state.replace_effect(
        Some(Rc::new(RefCell::new(EffectTiming {
            duration: Duration::from_secs(1).into(),
            ..EffectTiming::default()
        }))),
        now,
    );
    state
}

#[test]
fn zero_rate_play_clears_start_and_renews_ready_only_when_a_hold_is_resolved() {
    let now = Instant::now();
    for rate in [0.0, 1.0] {
        let mut state = effect(now);
        let _ = state.command(Command::Play, now).unwrap();
        state.advance(now, AdvanceMode::Tick);
        let _ = state.command(Command::SetRate(rate), now).unwrap();
        let _ = state.command(Command::Seek(0.5), now).unwrap();
        assert_eq!(state.play_state(now), PlayState::Running);
        assert!(state.has_start_time());
        let outcome = state.command(Command::Play, now).unwrap();
        assert_eq!(
            outcome.ready,
            if rate == 0.0 {
                Ready::Pending
            } else {
                Ready::Unchanged
            }
        );
        assert_eq!(state.is_pending(), rate == 0.0);
        assert_eq!(state.has_start_time(), rate != 0.0);
        assert_eq!(state.current_seconds(now), Some(0.5));
        assert_eq!(
            state.command(Command::Play, now).unwrap().ready,
            Ready::Unchanged
        );
        assert_eq!(
            state.command(Command::Cancel, now).unwrap().ready,
            if rate == 0.0 {
                Ready::Reject
            } else {
                Ready::Unchanged
            }
        );
    }
}

#[test]
fn zero_rate_play_commits_without_losing_its_position_or_scheduling_periodic_work() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(Command::Play, now).unwrap();
    state.advance(now, AdvanceMode::Tick);
    let _ = state.command(Command::SetRate(0.0), now).unwrap();
    let _ = state.command(Command::Seek(0.5), now).unwrap();
    assert_eq!(
        state.command(Command::Play, now).unwrap().ready,
        Ready::Pending
    );
    let service = now + Duration::from_secs(2);
    let events = state.advance(service, AdvanceMode::Tick);
    assert!(events.iter().any(
        |e| matches!(e, AnimationEvent::Playback(n) if n.kind == PlaybackNotificationKind::Ready)
    ));
    assert!(!state.is_pending());
    assert_eq!(state.play_state(service), PlayState::Running);
    assert_eq!(state.current_seconds(service), Some(0.5));
    assert!(state.has_start_time());
    assert_eq!(state.next_deadline(service), None);
}

#[test]
fn each_cancellation_has_one_shared_settlement_identity_and_its_own_event() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(Command::Pause, now).unwrap();
    let first = state.command(Command::Cancel, now).unwrap();
    let first_event = state
        .advance(now, AdvanceMode::Observe)
        .into_iter()
        .find_map(|e| {
            if let AnimationEvent::Playback(n) = e {
                n.promise_update().map(|update| (n, update))
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(first_event.1, first);
    let _ = state.command(Command::Play, now).unwrap();
    state.cancel(now);
    let second_event = state
        .advance(now, AdvanceMode::Observe)
        .into_iter()
        .find_map(|e| {
            if let AnimationEvent::Playback(n) = e {
                n.promise_update().map(|update| (n, update))
            } else {
                None
            }
        })
        .unwrap();
    assert_ne!(second_event.1.cancellation, first.cancellation);
    assert_eq!(second_event.1.ready, Ready::Reject);
    assert_eq!(second_event.1.finished, Finished::RejectAndRenew);
    assert!(!state.accepts(first_event.0));
    assert!(state.accepts(second_event.0));
}

#[test]
fn short_command_sequences_preserve_or_replace_ready_by_pending_operation() {
    let now = Instant::now();
    let mut state = effect(now);
    // The expectations follow the play/pause/seek/cancel algorithms, including
    // switching between pending tasks without replacing the ready promise.
    for (command, ready, finished, pending, play_state) in [
        (
            Command::Cancel,
            Ready::Unchanged,
            Finished::Unchanged,
            false,
            PlayState::Idle,
        ),
        (
            Command::Pause,
            Ready::Pending,
            Finished::Unchanged,
            true,
            PlayState::Paused,
        ),
        (
            Command::Pause,
            Ready::Unchanged,
            Finished::Unchanged,
            true,
            PlayState::Paused,
        ),
        (
            Command::Play,
            Ready::Unchanged,
            Finished::Unchanged,
            true,
            PlayState::Running,
        ),
        (
            Command::Pause,
            Ready::Unchanged,
            Finished::Unchanged,
            true,
            PlayState::Paused,
        ),
        (
            Command::Seek(0.5),
            Ready::Resolve,
            Finished::Unchanged,
            false,
            PlayState::Paused,
        ),
        (
            Command::Play,
            Ready::Pending,
            Finished::Unchanged,
            true,
            PlayState::Running,
        ),
        (
            Command::Finish,
            Ready::Resolve,
            Finished::Resolve,
            false,
            PlayState::Finished,
        ),
        (
            Command::Cancel,
            Ready::Unchanged,
            Finished::RejectAndRenew,
            false,
            PlayState::Idle,
        ),
        (
            Command::Cancel,
            Ready::Unchanged,
            Finished::Unchanged,
            false,
            PlayState::Idle,
        ),
    ] {
        let outcome = state.command(command, now).unwrap();
        assert_eq!(
            (outcome.ready, outcome.finished),
            (ready, finished),
            "{command:?}"
        );
        assert_eq!(state.is_pending(), pending, "{command:?}");
        assert_eq!(state.play_state(now), play_state, "{command:?}");
    }
}

#[test]
fn pending_pause_commits_its_hold_once_at_the_service_time() {
    let now = Instant::now();
    let mut state = AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_secs(1).into(),
            ..EffectTiming::default()
        },
    );
    let request = now + Duration::from_millis(200);
    let service = now + Duration::from_millis(300);
    assert_eq!(
        state.command(Command::Pause, request).unwrap().ready,
        Ready::Pending
    );
    assert_eq!(state.play_state(request), PlayState::Paused);
    assert_eq!(state.current_seconds(service), Some(0.3));
    assert_eq!(state.next_deadline(request), Some(request));
    assert!(!state.advance(service, AdvanceMode::Observe).iter().any(|event|
        matches!(event, AnimationEvent::Playback(n) if n.kind == PlaybackNotificationKind::Ready)));
    assert!(state.is_pending());
    let events = state.advance(service, AdvanceMode::Tick);
    assert_eq!(events.iter().filter(|event|
        matches!(event, AnimationEvent::Playback(n) if n.kind == PlaybackNotificationKind::Ready)).count(), 1);
    assert!(!state.is_pending());
    assert_eq!(
        state.current_seconds(now + Duration::from_secs(100)),
        Some(0.3)
    );
    assert_eq!(state.next_deadline(service), None);
    assert!(state.advance(service, AdvanceMode::Tick).is_empty());
}

#[test]
fn pending_pause_keeps_its_service_position_past_the_effect_end() {
    for observe_first in [false, true] {
        let now = Instant::now();
        let mut state = AnimationState::css(
            now,
            EffectTiming {
                duration: Duration::from_secs(1).into(),
                ..EffectTiming::default()
            },
        );
        let request = now + Duration::from_millis(800);
        let service = now + Duration::from_millis(1200);
        assert_eq!(
            state.command(Command::Pause, request).unwrap().ready,
            Ready::Pending
        );
        let pending_time = state.current_seconds(service);
        if observe_first {
            state.advance(service, AdvanceMode::Observe);
        }
        state.advance(service, AdvanceMode::Tick);
        assert!(!state.is_pending());
        assert_eq!(state.play_state(service), PlayState::Paused);
        assert_eq!(
            state.current_seconds(now + Duration::from_secs(2)),
            Some(1.2),
            "observe_first={observe_first}"
        );
        assert_eq!(pending_time, Some(1.2));
    }
}

#[test]
fn pending_pause_without_a_timeline_waits_until_seek_or_reattachment() {
    for seek in [false, true] {
        let now = Instant::now();
        let mut state = effect(now);
        let _ = state
            .command(
                Command::SetTimeline(moli_animation::TimelineState::None),
                now,
            )
            .unwrap();
        assert_eq!(
            state.command(Command::Pause, now).unwrap().ready,
            Ready::Pending
        );
        state.advance(now + Duration::from_secs(10), AdvanceMode::Tick);
        assert!(state.is_pending());
        assert_eq!(state.current_seconds(now), Some(0.0));
        assert_eq!(state.next_deadline(now), None);
        if seek {
            assert_eq!(
                state.command(Command::Seek(0.5), now).unwrap().ready,
                Ready::Resolve
            );
            assert!(!state.is_pending());
        } else {
            assert_eq!(
                state
                    .command(
                        Command::SetTimeline(moli_animation::TimelineState::Active),
                        now
                    )
                    .unwrap()
                    .ready,
                Ready::Unchanged
            );
            assert!(state.is_pending());
            state.advance(now, AdvanceMode::Tick);
            assert!(!state.is_pending());
        }
        assert_eq!(state.play_state(now), PlayState::Paused);
    }
}

#[test]
fn native_cancellation_and_command_cancellation_share_promise_actions() {
    for command in [Command::Play, Command::Pause] {
        let now = Instant::now();
        let mut state = effect(now);
        let _ = state.command(command, now).unwrap();
        let outcome = state.command(Command::Cancel, now).unwrap();
        assert_eq!(outcome.ready, Ready::Reject);
        assert_eq!(outcome.finished, Finished::RejectAndRenew);
        let events = state.advance(now, AdvanceMode::Observe);
        let cancel = events
            .iter()
            .find_map(|event| match event {
                AnimationEvent::Playback(n) if n.kind == PlaybackNotificationKind::Cancel => {
                    Some(n)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(cancel.promise_update(), Some(outcome));
        assert_eq!(
            state.command(Command::Cancel, now).unwrap().finished,
            Finished::Unchanged
        );
        assert!(state.advance(now, AdvanceMode::Tick).is_empty());
    }
}

#[test]
fn engine_does_not_discard_accepted_command_outcomes() {
    let now = Instant::now();
    let mut engine = AnimationEngine::default();
    let animation = engine.create(effect(now));
    let id = animation.borrow().id();
    assert_eq!(
        engine.command(id, Command::Play, now).unwrap().ready,
        Ready::Pending
    );
    assert_eq!(
        engine.command(id, Command::Pause, now).unwrap().ready,
        Ready::Unchanged
    );
    assert_eq!(
        engine.command(id, Command::Cancel, now).unwrap().finished,
        Finished::RejectAndRenew
    );
    assert!(engine.command(AnimationId(0), Command::Play, now).is_err());
}

#[test]
fn playback_rate_setter_completes_pending_pause_at_the_current_position() {
    let now = Instant::now();
    let mut state = effect(now);
    let _ = state.command(Command::Seek(0.5), now).unwrap();
    let _ = state.command(Command::Play, now).unwrap();
    let _ = state.command(Command::Pause, now).unwrap();
    assert_eq!(
        state.command(Command::SetRate(2.0), now).unwrap().ready,
        Ready::Resolve
    );
    assert!(!state.is_pending());
    assert_eq!(state.play_state(now), PlayState::Paused);
    assert_eq!(state.current_seconds(now), Some(0.5));
}

#[test]
fn finishing_without_a_timeline_keeps_ready_pending() {
    for (operation, play_state, finished) in [
        (Command::Play, PlayState::Finished, Finished::Resolve),
        (Command::Pause, PlayState::Paused, Finished::Unchanged),
    ] {
        let now = Instant::now();
        let mut state = effect(now);
        let _ = state
            .command(
                Command::SetTimeline(moli_animation::TimelineState::None),
                now,
            )
            .unwrap();
        let _ = state.command(operation, now).unwrap();
        let ready_generation = state.ready_generation();
        let outcome = state.command(Command::Finish, now).unwrap();
        assert_eq!(outcome.ready, Ready::Unchanged);
        assert_eq!(outcome.finished, finished);
        assert!(state.is_pending());
        assert_eq!(state.play_state(now), play_state);
        assert_eq!(state.current_seconds(now), Some(1.0));
        let events = state.advance(now, AdvanceMode::Tick);
        assert_eq!(
            events.iter().find_map(|event| match event {
                AnimationEvent::Playback(notification) => Some(notification.kind),
                _ => None,
            }),
            (finished == Finished::Resolve).then_some(PlaybackNotificationKind::Finish)
        );
        assert_eq!(
            state.commit_finish_notification(now),
            finished == Finished::Resolve
        );
        assert!(!state.commit_finish_notification(now));
        assert!(state.advance(now, AdvanceMode::Tick).is_empty());
        assert!(state.is_pending());
        assert_eq!(state.ready_generation(), ready_generation);
    }
}

#[test]
fn replacing_a_pending_pause_preserves_the_existing_running_mapping() {
    let now = Instant::now();
    let mut state = AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_secs(10).into(),
            ..EffectTiming::default()
        },
    );
    let _ = state
        .command(Command::Pause, now + Duration::from_millis(200))
        .unwrap();
    assert_eq!(
        state
            .command(Command::Play, now + Duration::from_millis(300))
            .unwrap()
            .ready,
        Ready::Unchanged
    );
    let service = now + Duration::from_millis(500);
    assert_eq!(state.current_seconds(service), Some(0.5));
    state.advance(service, AdvanceMode::Tick);
    assert_eq!(state.current_seconds(service), Some(0.5));
    assert_eq!(state.start_millis(now), Some(0.0));
}

#[test]
fn css_pause_replaces_the_operation_without_consuming_ready() {
    let now = Instant::now();
    let mut state = AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_secs(10).into(),
            ..EffectTiming::default()
        },
    );
    let _ = state.command(Command::Seek(5.0), now).unwrap();
    let _ = state.command(Command::Reverse, now).unwrap();
    state.set_css_paused(true, now);
    assert!(state.is_pending());
    assert_eq!(state.play_state(now), PlayState::Paused);
    state.advance(now, AdvanceMode::Tick);
    assert!(!state.is_pending());
    assert_eq!(state.play_state(now), PlayState::Paused);
}

#[test]
fn css_unpause_at_the_effect_end_schedules_play_without_rewinding() {
    let now = Instant::now();
    let mut state = AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_secs(10).into(),
            ..EffectTiming::default()
        },
    );
    state.set_css_paused(true, now);
    state.advance(now, AdvanceMode::Tick);
    let _ = state.command(Command::Seek(10.0), now).unwrap();
    let paused_ready = state.ready_generation();

    state.set_css_paused(false, now);
    assert!(state.is_pending());
    assert_ne!(state.ready_generation(), paused_ready);
    assert_eq!(state.current_seconds(now), Some(10.0));
    state.advance(now, AdvanceMode::Tick);
    assert_eq!(state.play_state(now), PlayState::Finished);
}
