//! DOM and CSS ownership around the renderer-independent playback state.
use crate::document_runtime::DomHandle;
use moli_animation::{
    AnimationState, CssTime, EffectProgress, EffectTiming, FillMode, PlaybackNotification,
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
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

/// Generated boxes have independent effects but share their originating
/// element's DOM identity. Declaration order follows the pseudo order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AnimationPseudo {
    #[default]
    Element,
    Marker,
    Before,
    After,
}

impl AnimationPseudo {
    pub(crate) fn pseudo_element(self) -> Option<style::selector_parser::PseudoElement> {
        use style::selector_parser::PseudoElement;
        match self {
            Self::Element => None,
            Self::Marker => Some(PseudoElement::Marker),
            Self::Before => Some(PseudoElement::Before),
            Self::After => Some(PseudoElement::After),
        }
    }

    pub(crate) fn selector(self) -> &'static str {
        match self {
            Self::Element => "",
            Self::Marker => "::marker",
            Self::Before => "::before",
            Self::After => "::after",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct AnimationCompositeOrder {
    pub(crate) pseudo: AnimationPseudo,
    kind: AnimationKind,
    owner: Option<DomHandle>,
    order: u64,
    id: moli_animation::AnimationId,
}

impl AnimationCompositeOrder {
    pub(crate) fn compare(
        self,
        other: Self,
        dom: &crate::dom::native::DomHost,
    ) -> std::cmp::Ordering {
        let rank = |kind| match kind {
            AnimationKind::CssTransition => 0,
            AnimationKind::CssAnimation => 1,
            AnimationKind::Script => 2,
        };
        rank(self.kind)
            .cmp(&rank(other.kind))
            .then_with(|| match (self.owner, other.owner) {
                (Some(left), Some(right)) if left != right => {
                    // Disconnected roots need a consistent relative order
                    // even when node allocation order differs within a root.
                    let root = |mut node| {
                        while let Some(root) = dom.root_node_handle(node) {
                            if let Some(host) = dom.shadow_root_host(root) {
                                node = host;
                            } else {
                                return root;
                            }
                        }
                        node
                    };
                    root(left).index().cmp(&root(right).index()).then_with(|| {
                        dom.compare_handles_in_shadow_including_tree_order(left, right)
                    })
                }
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| self.pseudo.cmp(&other.pseudo))
            .then_with(|| self.order.cmp(&other.order))
            .then_with(|| self.id.0.cmp(&other.id.0))
    }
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
    pub(crate) pseudo: Option<style::selector_parser::PseudoElement>,
    pub(crate) timing: EffectTiming,
    pub(crate) timing_overrides: TimingOverrides,
    pub(crate) keyframes_overridden: bool,
    pub(crate) frames: Vec<SpecifiedKeyframes>,
    pub(crate) easing: Easing,
}

impl KeyframeEffect {
    pub(crate) fn new(target: Option<DomHandle>) -> Self {
        Self {
            animation: Weak::new(),
            target,
            pseudo: None,
            timing: EffectTiming::default(),
            timing_overrides: TimingOverrides::default(),
            keyframes_overridden: false,
            frames: Vec::new(),
            easing: Easing::linear(),
        }
    }

    pub(crate) fn animation(&self) -> Option<Animation> {
        self.animation.upgrade()
    }

    pub(crate) fn detached_copy(&self) -> Self {
        Self {
            timing: self.timing.clone(),
            frames: self.frames.clone(),
            easing: self.easing.clone(),
            pseudo: self.pseudo.clone(),
            ..Self::new(self.target)
        }
    }

    pub(crate) fn set_keyframes(&mut self, mut frames: Vec<SpecifiedKeyframes>) {
        for frame in &mut frames {
            moli_animation::ensure_neutral_endpoints(&mut frame.values);
        }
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
        let interval =
            moli_animation::sample_keyframe_interval(&frame.values, self.eased_progress(progress))?;
        Some(SpecifiedSample {
            property: frame.property.clone(),
            from: interval.from.value.clone(),
            to: interval.to.value.clone(),
            progress: interval
                .from
                .easing
                .as_ref()
                .map_or(interval.progress, |easing| {
                    easing.sample(interval.progress, progress.before)
                }),
        })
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
    pub(crate) duration: moli_animation::EffectDuration,
    pub(crate) iterations: f64,
    pub(crate) paused: bool,
    pub(crate) fill: FillMode,
    pub(crate) easing: style::values::computed::TimingFunction,
    pub(crate) direction: String,
}

#[derive(Debug)]
pub(crate) struct CssAssociation {
    // Remains the event source even if script replaces or retargets the effect.
    pub(crate) pseudo: AnimationPseudo,
    pub(crate) owner: DomHandle,
    pub(crate) order: u64,
    pub(crate) controls_effect: bool,
    ignore_play_state: bool,
    paused: Option<bool>,
}

/// Browser associations do not enter moli-animation or its dependency graph.
#[derive(Debug)]
pub(crate) struct AnimationInstance {
    pub(crate) id: String,
    pub(crate) playback: AnimationState<KeyframeEffect>,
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
    pub(crate) css: Option<CssAssociation>,
    pub(crate) name: String,
    pub(crate) ignore_css_timeline: bool,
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
        let was_paused = self.playback.play_state(now) == moli_animation::PlayState::Paused;
        let outcome = self.playback.command(command, now)?;
        if self.css.is_none() && self.global_order.is_none() && !self.playback.is_idle() {
            self.global_order = Some(next_global_animation_order());
        }
        let changed_paused =
            was_paused != (self.playback.play_state(now) == moli_animation::PlayState::Paused);
        if let Some(css) = &mut self.css
            && (matches!(
                command,
                AnimationCommand::Play | AnimationCommand::Pause | AnimationCommand::Cancel
            ) || (changed_paused
                && matches!(
                    command,
                    AnimationCommand::Reverse | AnimationCommand::SetStartTime { .. }
                )))
        {
            css.ignore_play_state = true;
        }
        Ok(outcome)
    }

    pub(crate) fn script(now: Instant) -> Self {
        Self::new(
            AnimationKind::Script,
            String::new(),
            AnimationState::new(now),
            None,
        )
    }

    pub(crate) fn css(
        kind: AnimationKind,
        name: String,
        owner: DomHandle,
        pseudo: AnimationPseudo,
        now: Instant,
    ) -> Self {
        let mut effect = KeyframeEffect::new(Some(owner));
        effect.pseudo = pseudo.pseudo_element();
        let mut playback = AnimationState::css(now, effect);
        playback.set_iteration_events(kind == AnimationKind::CssAnimation);
        let association = CssAssociation {
            pseudo,
            owner,
            order: playback.id().0,
            controls_effect: true,
            ignore_play_state: false,
            paused: None,
        };
        Self::new(kind, name, playback, Some(association))
    }

    fn new(
        kind: AnimationKind,
        name: String,
        playback: AnimationState<KeyframeEffect>,
        css: Option<CssAssociation>,
    ) -> Self {
        Self {
            global_order: css.is_none().then(next_global_animation_order),
            id: String::new(),
            playback,
            kind,
            name,
            timeline_document: None,
            timeline_origin: None,
            execution_owner: None,
            service_owner: None,
            registered_target: None,
            css,
            ignore_css_timeline: false,
        }
    }

    pub(crate) fn css_owner(&self) -> Option<DomHandle> {
        self.css.as_ref().map(|css| css.owner)
    }

    pub(crate) fn effect_pseudo(&self) -> Option<style::selector_parser::PseudoElement> {
        self.playback.effect()?.borrow().pseudo.clone()
    }

    pub(crate) fn target(&self) -> Option<DomHandle> {
        self.playback.effect()?.borrow().target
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
        if let Some(css) = &mut self.css {
            css.controls_effect = false;
        }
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
        if self.css.is_some() {
            self.kind
        } else {
            AnimationKind::Script
        }
    }
    pub(crate) fn composite_order(&self) -> AnimationCompositeOrder {
        let id = self.playback.id();
        AnimationCompositeOrder {
            kind: self.composite_kind(),
            owner: self.css_owner(),
            pseudo: self
                .css
                .as_ref()
                .map_or(AnimationPseudo::Element, |css| css.pseudo),
            order: self
                .css
                .as_ref()
                .map_or_else(|| self.global_order.unwrap_or(id.0), |css| css.order),
            id,
        }
    }
    pub(crate) fn disassociate_css(&mut self) {
        self.css = None;
        self.playback.stop_css_observation();
    }

    pub(crate) fn uses_css_timeline_binding(&self) -> bool {
        self.kind == AnimationKind::CssAnimation && !self.ignore_css_timeline
    }
    pub(crate) fn progress(&self, now: Instant) -> Option<f64> {
        let progress = self.playback.progress(now)?;
        Some(self.playback.effect()?.borrow().eased_progress(progress))
    }
    pub(crate) fn sample_interval(
        &self,
        property: style::properties::PropertyDeclarationId<'_>,
        now: Instant,
    ) -> Option<SpecifiedSample> {
        let progress = self.playback.progress(now)?;
        let effect = self.playback.effect()?.borrow();
        let frame = effect
            .frames
            .iter()
            .rev()
            .find(|frame| frame.property.as_borrowed() == property)?;
        effect.sample_interval(frame, progress)
    }
    pub(crate) fn update_css_timing(&mut self, next: CssTiming, changed_at: Instant) {
        let Some(css) = &mut self.css else {
            return;
        };
        if css.controls_effect {
            self.playback
                .preserve_current_time_on_timing_change(changed_at);
            if let Some(effect) = self.playback.effect() {
                effect.borrow_mut().update_css_timing(&next);
            }
        }
        if !css.ignore_play_state && css.paused != Some(next.paused) {
            self.playback.set_css_paused(next.paused, changed_at);
            if css.paused.is_none() {
                // An admitted CSS animation starts with its initial play
                // state. Later CSS changes complete at the timeline tick.
                self.playback.commit_pending(changed_at);
            }
        }
        css.paused = Some(next.paused);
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
    authored_css: Option<String>,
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
            authored_css: Some(value.to_owned()),
            function,
        })
    }
    pub(crate) fn linear() -> Self {
        Self::from_computed(style::values::computed::TimingFunction::Keyword(
            style::values::generics::easing::TimingKeyword::Linear,
        ))
    }
    pub(crate) fn from_computed(function: style::values::computed::TimingFunction) -> Self {
        Self {
            authored_css: None,
            function,
        }
    }
    pub(crate) fn css_text(&self) -> std::borrow::Cow<'_, str> {
        use style_traits::ToCss;
        self.authored_css.as_deref().map_or_else(
            || self.function.to_css_string().into(),
            std::borrow::Cow::Borrowed,
        )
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

/// Document events contain only committed values. Playback notifications are
/// processed first so their promise reactions can run before event dispatch.
#[derive(Default)]
pub(crate) struct AnimationUpdates {
    pub(crate) notifications: Vec<(Animation, PlaybackNotification)>,
    pub(crate) events: Vec<QueuedAnimationEvent>,
}

impl AnimationUpdates {
    pub(crate) fn append(&mut self, mut other: Self) {
        self.notifications.append(&mut other.notifications);
        self.events.append(&mut other.events);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.notifications.is_empty() && self.events.is_empty()
    }

    pub(crate) fn retain_after_document_open(&mut self) {
        // The retiring CSS associations invalidate their pending notifications.
        self.notifications
            .retain(|(animation, _)| animation.borrow().css.is_none());
        // Committed playback events target the Animation object, including
        // CSSAnimation and CSSTransition objects whose owning elements are gone.
        self.events
            .retain(|event| matches!(&event.payload, CssLifecycleEvent::Playback(_)));
    }
}

pub(crate) enum CssLifecycleEvent {
    Animation(&'static str, String, f64),
    Transition(&'static str, String, f64),
    Playback(PlaybackEvent),
}

pub(crate) struct QueuedAnimationEvent {
    pub(crate) target: DomHandle,
    pub(crate) scheduled_time: Option<Instant>,
    pub(crate) order: AnimationCompositeOrder,
    pub(crate) payload: CssLifecycleEvent,
}

#[derive(Clone, Copy)]
pub(crate) enum PlaybackEventKind {
    Finish,
    Cancel,
}

pub(crate) struct PlaybackEvent {
    pub(crate) animation: Animation,
    pub(crate) kind: PlaybackEventKind,
    pub(crate) current_time: Option<f64>,
    pub(crate) timeline_time: Option<f64>,
    pub(crate) timing_document: Option<DomHandle>,
}

impl QueuedAnimationEvent {
    pub(crate) fn playback(
        animation: &Animation,
        target: DomHandle,
        kind: PlaybackEventKind,
        now: Instant,
    ) -> Self {
        let state = animation.borrow();
        let current_time = state
            .playback
            .current_seconds(now)
            .map(|seconds| seconds * 1000.0);
        let timeline_time = state
            .timeline_origin
            .filter(|_| state.playback.timeline().is_active())
            .map(|origin| {
                if now >= origin {
                    now.duration_since(origin).as_secs_f64() * 1000.0
                } else {
                    -origin.duration_since(now).as_secs_f64() * 1000.0
                }
            });
        Self {
            target,
            scheduled_time: match kind {
                PlaybackEventKind::Finish => state.playback.instant_at(state.playback.end_time()),
                PlaybackEventKind::Cancel => timeline_time.map(|_| now),
            },
            order: state.composite_order(),
            payload: CssLifecycleEvent::Playback(PlaybackEvent {
                animation: animation.clone(),
                kind,
                current_time,
                timeline_time,
                timing_document: state.timeline_document,
            }),
        }
    }
}
