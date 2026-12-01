use moli_animation::{
    AnimationCommand, AnimationEngine, AnimationEvent, AnimationState, CssTime, EffectTiming,
    FillMode, PlayState, PlaybackNotificationKind,
};
use std::time::{Duration, Instant};
fn effect(now: Instant) -> AnimationState {
    AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_millis(600).into(),
            fill: FillMode::Both,
            ..EffectTiming::default()
        },
    )
}
#[test]
fn reverse_completion_retires_time_service_but_preserves_fill_sampling() {
    let now = Instant::now();
    let mut engine = AnimationEngine::default();
    let animation = engine.create(effect(now));
    let id = animation.borrow().id();
    engine.advance(now + Duration::from_secs(1));
    assert!(
        engine
            .command(id, AnimationCommand::Reverse, now + Duration::from_secs(1))
            .is_ok()
    );
    engine.advance(now + Duration::from_secs(1));
    let end = now + Duration::from_millis(1600);
    let batch = engine.advance(end);
    assert!(batch[0].events.iter().any(
        |e| matches!(e,AnimationEvent::Playback(n) if n.kind==PlaybackNotificationKind::Finish)
    ));
    assert_eq!(engine.next_deadline(end), None);
    assert!(!engine.is_active());
    let state = engine.sample(id, end + Duration::from_secs(10)).unwrap();
    assert_eq!(state.local_time, Some(0.0));
    assert_eq!(state.play_state, PlayState::Finished);
    assert_eq!(state.progress.unwrap().fraction, 0.0);
    assert!(engine.advance(end + Duration::from_secs(10)).is_empty());
}
#[test]
fn changing_rate_after_completion_preserves_the_bounded_current_time() {
    let now = Instant::now();
    for command in [AnimationCommand::Reverse, AnimationCommand::SetRate(-1.0)] {
        let mut state = effect(now);
        state.advance(
            now + Duration::from_millis(600),
            moli_animation::AdvanceMode::Tick,
        );
        let later = now + Duration::from_secs(10);
        assert_eq!(state.current_seconds(later), Some(0.6));
        assert!(state.command(command, later).is_ok());
        assert_eq!(state.current_seconds(later), Some(0.6));
        if command == AnimationCommand::Reverse {
            assert!(state.is_pending());
            state.advance(later, moli_animation::AdvanceMode::Tick);
        }
        assert!(
            (state
                .current_seconds(later + Duration::from_millis(25))
                .unwrap()
                - 0.575)
                .abs()
                < 1e-9
        );
    }
}
#[test]
fn negative_end_delay_wakes_at_the_effective_end_not_the_full_duration() {
    let now = Instant::now();
    let state = effect(now);
    state.effect().unwrap().borrow_mut().end_delay = CssTime::from_seconds(-0.5).unwrap();
    let mut engine = AnimationEngine::default();
    let animation = engine.create(state);
    let id = animation.borrow().id();
    let end = now + Duration::from_millis(100);
    engine.advance(now);
    assert_eq!(engine.next_deadline(now), Some(end));
    let finished = engine.advance(end);
    assert!(finished[0].events.iter().any(
        |e| matches!(e,AnimationEvent::Playback(n) if n.kind==PlaybackNotificationKind::Finish)
    ));
    assert_eq!(engine.next_deadline(end), None);
    assert_eq!(
        engine
            .sample(id, now + Duration::from_millis(250))
            .unwrap()
            .play_state,
        PlayState::Finished
    );
}
#[test]
fn reverse_crosses_phase_boundaries_before_reaching_the_playback_end() {
    let now = Instant::now();
    let state = effect(now);
    state.effect().unwrap().borrow_mut().delay = CssTime::from_seconds(0.2).unwrap();
    state.effect().unwrap().borrow_mut().end_delay = CssTime::from_seconds(0.1).unwrap();
    let mut engine = AnimationEngine::default();
    let animation = engine.create(state);
    let id = animation.borrow().id();
    engine.advance(now + Duration::from_secs(1));
    let _ = engine
        .command(id, AnimationCommand::Reverse, now + Duration::from_secs(1))
        .unwrap();
    let reversed_at = now + Duration::from_secs(1);
    let end_delay_boundary = now + Duration::from_millis(1100);
    let start_delay_boundary = now + Duration::from_millis(1700);
    let end = now + Duration::from_millis(1900);
    engine.advance(reversed_at);
    assert_eq!(engine.next_deadline(reversed_at), Some(end_delay_boundary));
    engine.advance(end_delay_boundary);
    assert_eq!(
        engine.next_deadline(end_delay_boundary),
        Some(start_delay_boundary)
    );
    engine.advance(start_delay_boundary);
    assert_eq!(engine.next_deadline(start_delay_boundary), Some(end));
    engine.advance(end);
    assert_eq!(engine.next_deadline(end), None);
    assert!(!engine.is_active());
}
