use moli_animation::{
    AdvanceMode, AnimationCommand, AnimationEvent, AnimationState, EffectTiming, FillMode,
    KeyframeValue, sample_keyframe_interval,
};
use std::time::{Duration, Instant};
use std::{cell::RefCell, rc::Rc};

fn effect(now: Instant) -> AnimationState {
    let mut animation = AnimationState::new(now);
    animation.replace_effect(
        Some(Rc::new(RefCell::new(EffectTiming {
            duration: Duration::from_secs(1).into(),
            fill: FillMode::Both,
            ..EffectTiming::default()
        }))),
        now,
    );
    animation
}

#[test]
fn css_iteration_events_follow_forward_reverse_and_seek_boundaries() {
    let now = Instant::now();
    let mut animation = AnimationState::css(
        now,
        EffectTiming {
            duration: Duration::from_secs(1).into(),
            iterations: 3.,
            ..EffectTiming::default()
        },
    );
    animation.set_iteration_events(true);
    let iterations = |events: Vec<AnimationEvent>| {
        events
            .into_iter()
            .filter_map(|event| match event {
                AnimationEvent::Iteration { elapsed } => Some(elapsed),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    assert!(iterations(animation.advance(now, AdvanceMode::Tick)).is_empty());
    let first = now + Duration::from_secs(1);
    assert_eq!(animation.next_deadline(now), Some(first));
    assert_eq!(
        iterations(animation.advance(first, AdvanceMode::Tick)),
        [1.]
    );
    assert_eq!(
        animation.next_deadline(first),
        Some(now + Duration::from_secs(2))
    );

    let _ = animation
        .command(AnimationCommand::Seek(2.5), first)
        .unwrap();
    assert_eq!(
        iterations(animation.advance(first, AdvanceMode::Tick)),
        [2.]
    );
    let _ = animation
        .command(AnimationCommand::SetRate(-1.), first)
        .unwrap();
    let reverse = first + Duration::from_nanos(500_000_001);
    assert_eq!(animation.next_deadline(first), Some(reverse));
    assert_eq!(
        iterations(animation.advance(reverse, AdvanceMode::Tick)),
        [2.]
    );

    let _ = animation
        .command(AnimationCommand::Seek(0.25), reverse)
        .unwrap();
    assert_eq!(
        iterations(animation.advance(reverse, AdvanceMode::Tick)),
        [1.]
    );
    let end = reverse + Duration::from_millis(250);
    assert_eq!(animation.next_deadline(reverse), Some(end));
    assert!(iterations(animation.advance(end, AdvanceMode::Tick)).is_empty());
    assert_eq!(animation.next_deadline(end), None);
}

#[test]
fn pause_seek_resume_and_rate_share_one_local_clock() {
    let now = Instant::now();
    let mut animation = effect(now);
    assert!(animation.play(now));
    assert_eq!(animation.next_deadline(now), Some(now));
    assert!(animation.commit_pending(now));
    animation.pause(now + Duration::from_millis(200));
    assert!(animation.is_pending());
    assert!(animation.commit_pending(now + Duration::from_millis(200)));
    let resumed = now + Duration::from_secs(10);
    assert_eq!(animation.current_seconds(resumed), Some(0.2));
    assert_eq!(animation.next_deadline(resumed), Some(resumed));
    animation.advance(resumed, AdvanceMode::Tick);
    assert_eq!(animation.next_deadline(resumed), None);

    let _ = animation
        .command(AnimationCommand::Seek(0.4), resumed)
        .unwrap();
    assert!(animation.play(resumed));
    assert!(animation.commit_pending(resumed));
    let later = resumed + Duration::from_millis(100);
    assert_eq!(animation.current_seconds(later), Some(0.5));
    let _ = animation
        .command(AnimationCommand::SetRate(-2.0), later)
        .unwrap();
    assert!(
        (animation
            .current_seconds(later + Duration::from_millis(100))
            .unwrap()
            - 0.3)
            .abs()
            < 1e-9
    );
}

#[test]
fn transferring_effect_preserves_identity_and_playback() {
    let now = Instant::now();
    let mut animation = effect(now);
    assert!(animation.play(now));
    assert!(animation.commit_pending(now));
    let id = animation.id();
    let mut source = effect(now);
    source.effect().unwrap().borrow_mut().duration = Duration::from_secs(2).into();
    let effect = source.replace_effect(None, now).unwrap();
    animation.replace_effect(Some(effect.clone()), now);
    let current = now + Duration::from_millis(200);
    assert_eq!(animation.id(), id);
    assert_ne!(animation.id(), source.id());
    assert_eq!(animation.current_seconds(current), Some(0.2));
    assert_eq!(animation.progress(current).unwrap().fraction, 0.1);
    assert!(source.effect().is_none());
    assert!(Rc::ptr_eq(animation.effect().unwrap(), &effect));
}

#[test]
fn interval_selection_accepts_host_easing_and_preserves_overshoot() {
    let frames: [KeyframeValue<String, ()>; 3] = [
        KeyframeValue::new(0.0, "start".into()),
        KeyframeValue::new(0.4, "middle".into()),
        KeyframeValue::new(1.0, "end".into()),
    ];
    let sample = sample_keyframe_interval(&frames, 0.25).unwrap();
    assert_eq!(
        (sample.from.value.as_deref(), sample.to.value.as_deref()),
        (Some("start"), Some("middle"))
    );
    assert_eq!(sample.progress, 0.625);
    assert!(sample_keyframe_interval(&frames, -0.1).unwrap().progress < 0.0);
    assert!(sample_keyframe_interval(&frames, 1.1).unwrap().progress > 1.0);
}

#[test]
fn script_playback_advances_without_css_lifecycle_events() {
    let now = Instant::now();
    let css = effect(now);
    let mut animation = AnimationState::new(now);
    animation.replace_effect(css.effect().cloned(), now);
    assert!(animation.play(now));
    let records = animation.advance(now, AdvanceMode::Tick);
    assert!(!records.is_empty());
    assert!(
        records
            .iter()
            .all(|event| matches!(event, AnimationEvent::Playback(_)))
    );
}

#[test]
fn infinite_effects_need_sampling_without_repeated_timer_wakes() {
    let now = Instant::now();
    let mut animation = effect(now);
    animation.effect().unwrap().borrow_mut().iterations = f64::INFINITY;
    assert!(animation.play(now));
    assert!(animation.commit_pending(now));
    animation.advance(now, AdvanceMode::Tick);
    let later = now + Duration::from_secs(100);
    assert!(animation.needs_timeline_service(later));
    assert_eq!(animation.next_deadline(later), None);
    animation.pause(later);
    assert!(animation.needs_timeline_service(later));
    assert!(animation.commit_pending(later));
    assert!(!animation.needs_timeline_service(later));
}
