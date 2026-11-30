//! DOM and CSS ownership around the renderer-independent playback state.
use crate::document_runtime::DomHandle;
use moli_animation::{
    AnimationState, CssTime, EffectProgress, EffectTiming, FillMode, PlaybackNotification,
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

mod keyframes;
pub(crate) use keyframes::{
    KeyframeDeclarations, KeyframeTrackBuilder, SpecifiedKeyframes, SpecifiedSample,
};

pub(crate) type Animation = Rc<RefCell<AnimationInstance>>;
pub(crate) type Effect = Rc<RefCell<KeyframeEffect>>;

static NEXT_GLOBAL_ANIMATION_ORDER: AtomicU64 = AtomicU64::new(1);

fn next_global_animation_order() -> u64 {
    NEXT_GLOBAL_ANIMATION_ORDER.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AnimationKind {
    CssAnimation,
    CssTransition,
    Script,
}

/// Browser cascade origin accompanies each engine value without coupling the
/// renderer-independent timing/effect model to CSS cascade levels.
pub(crate) struct EffectSample {
    pub(crate) value: SpecifiedSample,
    pub(crate) kind: AnimationKind,
}
impl std::ops::Deref for EffectSample {
    type Target = SpecifiedSample;
    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

#[derive(Debug, Default)]
pub(crate) struct TimingOverrides {
    pub(crate) delay: bool,
    pub(crate) duration: bool,
    pub(crate) iterations: bool,
    pub(crate) fill: bool,
    pub(crate) direction: bool,
}

#[derive(Debug)]
pub(crate) struct KeyframeEffect {
    animation: Weak<RefCell<AnimationInstance>>,
    pub(crate) target: Option<DomHandle>,
    pub(crate) timing: EffectTiming,
    pub(crate) timing_overrides: TimingOverrides,
    pub(crate) keyframes_overridden: bool,
    pub(crate) frames: Vec<SpecifiedKeyframes>,
    pub(crate) easing: Easing,
    frame_easings: std::collections::HashMap<String, Easing>,
}

impl KeyframeEffect {
    pub(crate) fn new(target: Option<DomHandle>) -> Self {
        Self {
            animation: Weak::new(),
            target,
            timing: EffectTiming::default(),
            timing_overrides: TimingOverrides::default(),
            keyframes_overridden: false,
            frames: Vec::new(),
            easing: Easing::linear(),
            frame_easings: Default::default(),
        }
    }

    pub(crate) fn animation(&self) -> Option<Animation> {
        self.animation.upgrade()
    }

    pub(crate) fn set_keyframes(&mut self, mut frames: Vec<SpecifiedKeyframes>) {
        for frame in &mut frames {
            frame.ensure_neutral_endpoints();
        }
        self.frame_easings = frames
            .iter()
            .flat_map(|f| &f.values)
            .filter_map(|v| v.easing.as_ref())
            .filter_map(|css| Easing::parse(css).map(|e| (css.clone(), e)))
            .collect();
        self.frames = frames;
    }

    pub(crate) fn eased_progress(&self, progress: EffectProgress) -> f64 {
        self.easing.sample(progress.fraction, progress.before)
    }

    pub(crate) fn sample_interval(
        &self,
        frame: &SpecifiedKeyframes,
        progress: EffectProgress,
    ) -> Option<SpecifiedSample> {
        let mut sample = frame.sample_interval(self.eased_progress(progress))?;
        if let Some(css) = sample.easing.take()
            && let Some(easing) = self.frame_easings.get(&css)
        {
            sample.progress = easing.sample(sample.progress, progress.before);
        }
        Some(sample)
    }

    fn update_css_timing(&mut self, next: &CssTiming) {
        macro_rules! update {
            ($field:ident) => {
                if !self.timing_overrides.$field {
                    self.timing.$field = next.$field;
                }
            };
        }
        update!(delay);
        update!(duration);
        update!(iterations);
        update!(fill);
        if !self.timing_overrides.direction {
            self.timing.direction.clone_from(&next.direction);
        }
    }
}

impl AsRef<EffectTiming> for KeyframeEffect {
    fn as_ref(&self) -> &EffectTiming {
        &self.timing
    }
}

/// An incoming CSS declaration. Script overrides are tracked per timing member,
/// so later CSS changes cannot undo effect.updateTiming().
#[derive(Debug)]
pub(crate) struct CssTiming {
    pub(crate) delay: CssTime,
    pub(crate) duration: Duration,
    pub(crate) iterations: f64,
    pub(crate) paused: bool,
    pub(crate) fill: FillMode,
    pub(crate) easing: String,
    pub(crate) direction: String,
}

/// Browser associations do not enter moli-animation or its dependency graph.
#[derive(Debug)]
pub(crate) struct AnimationInstance {
    pub(crate) playback: AnimationState<KeyframeEffect>,
    pub(crate) composite_order: u64,
    // CSS declaration order and global order have different admission points.
    // An orphaned CSS animation joins the global list when it first leaves idle.
    global_order: Option<u64>,
    pub(crate) kind: AnimationKind,
    pub(crate) timeline_document: Option<crate::document_runtime::DomHandle>,
    pub(crate) timeline_origin: Option<Instant>,
    pub(crate) execution_owner: Option<crate::native_bridge::WindowDocumentTaskTarget>,
    // Rendering service follows a live timeline/target, not the wrapper's realm.
    // Losing the creator realm does not cancel a script-owned animation.
    pub(crate) service_owner: Option<crate::native_bridge::WindowDocumentTaskTarget>,
    pub(crate) registered_target: Option<DomHandle>,
    pub(crate) css_owner: Option<DomHandle>,
    pub(crate) name: String,
    pub(crate) published_finished_generation: Option<u64>,
    pub(crate) ignore_css_play_state: bool,
    pub(crate) ignore_css_timeline: bool,
    pub(crate) css_paused: Option<bool>,
    pub(crate) owned_by_css: bool,
    // A script assignment of .effect takes over the animation's associated
    // effect. Individual effect timing and keyframe overrides live on it.
    pub(crate) css_controls_effect: bool,
}
impl AnimationInstance {
    /// CSS control belongs to the browser association; playback and promise
    /// changes are decided once by the renderer-independent command contract.
    pub(crate) fn command(
        &mut self,
        command: moli_animation::AnimationCommand,
        now: Instant,
    ) -> Result<moli_animation::CommandOutcome, moli_animation::InvalidPlaybackState> {
        use moli_animation::AnimationCommand;
        let was_paused = self.playback.play_state(now) == "paused";
        let outcome = self.playback.command(command, now)?;
        if !self.owned_by_css && self.global_order.is_none() && !self.playback.is_idle() {
            self.global_order = Some(next_global_animation_order());
        }
        let changed_paused = was_paused != (self.playback.play_state(now) == "paused");
        if matches!(
            command,
            AnimationCommand::Play | AnimationCommand::Pause | AnimationCommand::Cancel
        ) || (changed_paused
            && matches!(
                command,
                AnimationCommand::Reverse | AnimationCommand::SetStartTime { .. }
            ))
        {
            self.ignore_css_play_state = true;
        }
        Ok(outcome)
    }
    pub(crate) fn new(kind: AnimationKind, name: String, now: Instant) -> Self {
        let mut playback = if kind == AnimationKind::Script {
            AnimationState::new(now)
        } else {
            AnimationState::css(now, KeyframeEffect::new(None))
        };
        playback.set_iteration_events(kind == AnimationKind::CssAnimation);
        Self {
            composite_order: playback.id().0,
            global_order: (kind == AnimationKind::Script).then(next_global_animation_order),
            playback,
            kind,
            name,
            timeline_document: None,
            timeline_origin: None,
            execution_owner: None,
            service_owner: None,
            registered_target: None,
            css_owner: None,
            published_finished_generation: None,
            ignore_css_play_state: false,
            ignore_css_timeline: false,
            css_paused: None,
            owned_by_css: kind != AnimationKind::Script,
            css_controls_effect: kind != AnimationKind::Script,
        }
    }
    pub(crate) fn target(&self) -> Option<DomHandle> {
        self.playback.effect()?.borrow().target
    }

    pub(crate) fn finish_notification_is_pending(&self, now: Instant) -> bool {
        self.published_finished_generation != Some(self.playback.finished_generation())
            && !self.playback.is_pending()
            && self.playback.play_state(now) == "finished"
    }

    pub(crate) fn mark_finish_notified(&mut self, now: Instant) -> bool {
        if !self.finish_notification_is_pending(now) {
            return false;
        }
        self.published_finished_generation = Some(self.playback.finished_generation());
        true
    }

    /// Both association changes are committed before publishing either
    /// wrapper or updating layout. No effect data is copied.
    pub(crate) fn set_effect(
        animation: &Animation,
        effect: Option<Effect>,
        now: Instant,
    ) -> Option<Animation> {
        let previous = effect
            .as_ref()
            .and_then(|effect| effect.borrow().animation());
        if let Some(previous) = &previous {
            debug_assert!(!Rc::ptr_eq(previous, animation));
            previous.borrow_mut().replace_effect(None, now);
        }
        animation.borrow_mut().replace_effect(effect, now);
        Self::link_effect(animation);
        previous
    }

    fn replace_effect(&mut self, effect: Option<Effect>, now: Instant) {
        self.css_controls_effect = false;
        if let Some(previous) = self.playback.replace_effect(effect, now) {
            previous.borrow_mut().animation = Weak::new();
        }
    }

    pub(crate) fn shared(self) -> Animation {
        let animation = Rc::new(RefCell::new(self));
        Self::link_effect(&animation);
        animation
    }

    fn link_effect(animation: &Animation) {
        if let Some(effect) = animation.borrow().playback.effect() {
            effect.borrow_mut().animation = Rc::downgrade(animation);
        }
    }
    pub(crate) fn composite_kind(&self) -> AnimationKind {
        if self.owned_by_css {
            self.kind
        } else {
            AnimationKind::Script
        }
    }
    pub(crate) fn composite_order(&self) -> u64 {
        if self.owned_by_css {
            self.composite_order
        } else {
            // Idle orphaned CSS animations have no defined composite order.
            self.global_order.unwrap_or(self.playback.id().0)
        }
    }
    pub(crate) fn disassociate_css(&mut self) {
        self.owned_by_css = false;
        self.css_owner = None;
        self.playback.set_iteration_events(false);
    }

    pub(crate) fn uses_css_timeline_binding(&self) -> bool {
        self.kind == AnimationKind::CssAnimation && !self.ignore_css_timeline
    }
    pub(crate) fn cancel(&mut self, now: Instant) {
        self.ignore_css_play_state = true;
        self.playback.cancel(now);
    }
    pub(crate) fn progress(&self, now: Instant) -> Option<f64> {
        let progress = self.playback.progress(now)?;
        Some(self.playback.effect()?.borrow().eased_progress(progress))
    }
    pub(crate) fn sample_interval(&self, property: &str, now: Instant) -> Option<SpecifiedSample> {
        let progress = self.playback.progress(now)?;
        let effect = self.playback.effect()?.borrow();
        let frame = effect
            .frames
            .iter()
            .rev()
            .find(|frame| frame.property == property)?;
        effect.sample_interval(frame, progress)
    }
    pub(crate) fn update_css_timing(&mut self, next: CssTiming, changed_at: Instant) {
        if self.css_controls_effect {
            self.playback
                .preserve_current_time_on_timing_change(changed_at);
            if let Some(effect) = self.playback.effect() {
                effect.borrow_mut().update_css_timing(&next);
            }
        }
        if !self.ignore_css_play_state && self.css_paused != Some(next.paused) {
            self.playback.set_css_paused(next.paused, changed_at);
            if self.css_paused.is_none() {
                // An admitted CSS animation starts with its initial play
                // state. Later CSS changes complete at the timeline tick.
                self.playback.commit_pending(changed_at);
            }
        }
        self.css_paused = Some(next.paused);
    }
}

impl moli_animation::PlaybackState for AnimationInstance {
    type Effect = KeyframeEffect;

    fn playback(&self) -> &AnimationState<KeyframeEffect> {
        &self.playback
    }
    fn playback_mut(&mut self) -> &mut AnimationState<KeyframeEffect> {
        &mut self.playback
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Easing {
    pub(crate) css: String,
    function: style::values::computed::easing::TimingFunction,
}

impl Easing {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        use style::{
            context::QuirksMode,
            custom_properties::AttrTaint,
            parser::{Parse, ParserContext},
            stylesheets::{CssRuleType, Origin, UrlExtraData},
        };
        let url = UrlExtraData::from(url::Url::parse("about:blank").ok()?);
        let context = ParserContext::new(
            Origin::Author,
            &url,
            Some(CssRuleType::Style),
            style_traits::ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            Default::default(),
            None,
            None,
            AttrTaint::default(),
        );
        let function = cssparser::Parser::new(value)
            .parse_entirely(|input| {
                style::values::specified::easing::TimingFunction::parse(&context, input)
            })
            .ok()?
            .to_computed_value_without_context()?;
        Some(Self {
            css: value.to_owned(),
            function,
        })
    }
    pub(crate) fn linear() -> Self {
        Self {
            css: "linear".to_owned(),
            function: style::values::computed::easing::TimingFunction::Keyword(
                style::values::generics::easing::TimingKeyword::Linear,
            ),
        }
    }
    pub(crate) fn sample(&self, progress: f64, before: bool) -> f64 {
        use style::values::generics::easing::BeforeFlag;
        self.function.calculate_output(
            progress,
            if before {
                BeforeFlag::Set
            } else {
                BeforeFlag::Unset
            },
            1e-7,
        )
    }
}

/// Notifications are values collected during commit and delivered afterwards.
pub(crate) enum CssLifecycleEvent {
    Animation(&'static str, String, f64),
    Transition(&'static str, String, f64),
    Playback(PlaybackEvent),
}

pub(crate) struct PlaybackEvent {
    pub(crate) animation: Animation,
    pub(crate) notification: PlaybackNotification,
    state: PlaybackEventState,
}

enum PlaybackEventState {
    PendingNotification,
    Queued(PlaybackEventSnapshot),
}

#[derive(Clone, Copy)]
pub(crate) struct PlaybackEventSnapshot {
    pub(crate) current_time: Option<f64>,
    pub(crate) timeline_time: Option<f64>,
}

impl PlaybackEvent {
    fn new(animation: Animation, notification: PlaybackNotification) -> Self {
        Self {
            animation,
            notification,
            state: PlaybackEventState::PendingNotification,
        }
    }

    /// Capture the payload when the notification runs, before dispatch or
    /// any promise reaction can change the animation's time.
    pub(crate) fn queue(&mut self, now: Instant) {
        if matches!(self.state, PlaybackEventState::Queued(_)) {
            return;
        }
        let (current_time, timeline_time) = {
            let state = self.animation.borrow();
            (
                state
                    .playback
                    .current_seconds(now)
                    .map(|seconds| seconds * 1000.0),
                state
                    .timeline_origin
                    .filter(|_| state.playback.timeline().is_active())
                    .map(|origin| {
                        if now >= origin {
                            now.duration_since(origin).as_secs_f64() * 1000.0
                        } else {
                            -origin.duration_since(now).as_secs_f64() * 1000.0
                        }
                    }),
            )
        };
        self.state = PlaybackEventState::Queued(PlaybackEventSnapshot {
            current_time,
            timeline_time,
        });
    }

    pub(crate) fn snapshot(&self) -> Option<PlaybackEventSnapshot> {
        match self.state {
            PlaybackEventState::PendingNotification => None,
            PlaybackEventState::Queued(snapshot) => Some(snapshot),
        }
    }
}

impl CssLifecycleEvent {
    pub(crate) fn queued_finish(animation: Animation, now: Instant) -> Self {
        let notification = animation
            .borrow()
            .playback
            .notification(moli_animation::PlaybackNotificationKind::Finish);
        let mut playback = PlaybackEvent::new(animation, notification);
        playback.queue(now);
        Self::Playback(playback)
    }

    pub(crate) fn playback(
        animation: Animation,
        notification: PlaybackNotification,
        now: Instant,
    ) -> Self {
        let mut playback = PlaybackEvent::new(animation, notification);
        if notification.kind == moli_animation::PlaybackNotificationKind::Cancel {
            playback.queue(now);
        }
        Self::Playback(playback)
    }
}
