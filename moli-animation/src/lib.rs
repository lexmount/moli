//! Renderer-independent animation playback and effect timing.
//!
//! The caller supplies a monotonic time for every operation. This crate does not
//! read the clock, schedule timers, own DOM nodes, parse CSS, or invoke JavaScript.
//! `AnimationEngine` manages stable identities and active instances. `sample`
//! is read-only. Commands run on the playback owner and `advance` commits all active
//! states and returns their updates. The host applies its parsed easing and
//! typed interpolation and dispatches JavaScript. It can query `next_deadline`
//! after delivery to account for any playback changes made by callbacks.
//!
//! The default engine stores `AnimationState` directly. A host implementing the
//! two `PlaybackState` accessors can retain its associations in the same shared
//! allocation; no playback copy, browser dependency or callback is needed.
//!
//! ```
//! use moli_animation::{AnimationCommand, AnimationEngine, AnimationState, EffectTiming};
//! use std::{cell::RefCell, rc::Rc};
//! use std::time::{Duration, Instant};
//!
//! let now = Instant::now();
//! let mut state = AnimationState::new(now);
//! state.replace_effect(Some(Rc::new(RefCell::new(EffectTiming {
//!     duration: Duration::from_secs(1).into(),
//!     ..EffectTiming::default()
//! }))), now);
//! let mut engine = AnimationEngine::default();
//! let animation = engine.create(state);
//! let id = animation.borrow().id();
//! let outcome = engine.command(id, AnimationCommand::Play, now).unwrap();
//! assert_eq!(outcome.ready, moli_animation::ReadyPromiseUpdate::Pending);
//! engine.advance(now);
//! assert_eq!(engine.next_deadline(now), Some(now + Duration::from_secs(1)));
//! let sample = engine.sample(id, now + Duration::from_millis(250)).unwrap();
//! assert_eq!(sample.progress.unwrap().fraction, 0.25);
//! ```
#![forbid(unsafe_code)]

mod engine;
mod keyframes;
mod playback;
mod timing;
mod transition;

pub use engine::{AnimationEngine, AnimationUpdate, PlaybackState};
pub use keyframes::{
    KeyframeInterval, KeyframeValue, ensure_neutral_endpoints, resolve_keyframe_offsets,
    sample_keyframe_interval,
};
pub use playback::{
    AdvanceMode, AnimationCommand, AnimationEvent, AnimationId, AnimationSample, AnimationState,
    CommandOutcome, FinishedPromiseUpdate, InvalidPlaybackState, PhaseEvent, PlayState,
    PlaybackNotification, PlaybackNotificationKind, ReadyPromiseUpdate, TimelineState,
};
pub use timing::{
    AnimationPhase, CssTime, EffectDuration, EffectProgress, EffectTiming, FillMode,
    PlaybackDirection, SamplingMode, active_duration, duration,
};
pub use transition::{ReversalTiming, reverse_transition_timing};
