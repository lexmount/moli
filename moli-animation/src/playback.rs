use crate::{
    AnimationPhase, CssTime, EffectProgress, EffectTiming, SamplingMode,
    timing::{compare_time, phase_at, signed_seconds},
};
use std::{
    cell::{Ref, RefCell},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AnimationId(pub u64);

static NEXT_ANIMATION_ID: AtomicU64 = AtomicU64::new(1);

// CSS event history is distinct from the effect's three sampling phases.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CssPhase {
    Idle,
    Pending,
    Before,
    Active,
    After,
}

/// Play and pause tasks share a ready promise, but commit different clock
/// changes. Switching between them preserves the pending promise's identity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum PendingOperation {
    #[default]
    None,
    Play,
    Pause,
}

#[derive(Clone, Copy, Debug)]
struct PendingCancel {
    ready: ReadyPromiseUpdate,
    elapsed: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FinishState {
    Unfinished,
    Pending,
    Notified,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PlayMode {
    Play,
    CssUnpause,
    Reverse,
}

/// Explicit positioning preserves an author's time outside the playback range.
/// Continuous updates retain the natural boundary and reevaluate timing edits.
#[derive(Clone, Copy)]
enum FinishedStateUpdate {
    Continuous,
    Seek,
}

/// Association with a supported monotonically increasing timeline is distinct
/// from whether that timeline can currently supply a resolved time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimelineState {
    None,
    Inactive,
    Active,
}
impl TimelineState {
    pub fn is_active(self) -> bool {
        self == Self::Active
    }
}

/// Playback owns the association with an effect. The effect supplies timing
/// and can outlive this animation or move to another one.
#[derive(Debug)]
pub struct AnimationState<E = EffectTiming> {
    id: AnimationId,
    phase: AnimationPhase,
    css_phase: CssPhase,
    phase_elapsed: f64,
    iteration_events: bool,
    css_iteration: Option<f64>,
    // Start time is measured from the anchor so signed, sub-frame positions
    // do not depend on whether an Instant can represent them directly.
    anchor: Instant,
    start_time: Option<f64>,
    hold_time: Option<f64>,
    previous_current_time: Option<f64>,
    rate: f64,
    effect: Option<Rc<RefCell<E>>>,
    pending_cancel: Option<PendingCancel>,
    pending: PendingOperation,
    timeline: TimelineState,
    finish_state: FinishState,
    cycle: u64,
    ready_generation: u64,
    rejected_ready_generation: Option<u64>,
    finished_generation: u64,
}

#[derive(Clone, Debug)]
pub struct PropertyKeyframes<V = String> {
    pub property: String,
    pub values: Vec<KeyframeValue<V>>,
}

impl<V> PropertyKeyframes<V> {
    /// Complete a sorted property track without resolving authored CSS values.
    /// Neutral endpoints depend on the underlying value at sampling time.
    pub fn ensure_neutral_endpoints(&mut self) {
        if self.values.is_empty() {
            return;
        }
        if self.values.first().is_none_or(|v| v.offset != 0.0) {
            self.values.insert(0, KeyframeValue::underlying(0.0));
        }
        if self.values.last().is_none_or(|v| v.offset != 1.0) {
            self.values.push(KeyframeValue::underlying(1.0));
        }
    }
}

// The host chooses the value representation. Interval selection only needs
// offsets and cloning; parsed CSS declarations never enter a serialization loop.
impl<V: Clone> PropertyKeyframes<V> {
    pub fn sample_interval(&self, progress: f64) -> Option<PropertySample<V>> {
        let values = &self.values;
        let first = values.first()?;
        let last = values.last()?;
        let (from, to) = if progress < 0.0 && values.get(1).is_some_and(|v| v.offset == 0.0) {
            (first, first)
        } else if progress >= 1.0
            && values
                .get(values.len().saturating_sub(2))
                .is_some_and(|v| v.offset == 1.0)
        {
            (last, last)
        } else {
            let pair = values
                .windows(2)
                .rev()
                .find(|v| v[0].offset <= progress && v[0].offset < 1.0)
                .or_else(|| values.windows(2).next())?;
            (&pair[0], &pair[1])
        };
        let range = to.offset - from.offset;
        let local = if range == 0.0 {
            1.0
        } else {
            (progress - from.offset) / range
        };
        Some(PropertySample {
            property: self.property.clone(),
            from: from.value.clone(),
            to: to.value.clone(),
            progress: local,
            easing: from.easing.clone(),
        })
    }
}

/// Per-property keyframe information survives interval selection and sorting.
#[derive(Clone, Debug)]
pub struct KeyframeValue<V = String> {
    pub offset: f64,
    /// None is a neutral endpoint, resolved against the current underlying
    /// value during effect-stack composition, never against creation-time style.
    pub value: Option<V>,
    pub easing: Option<String>,
}
impl<V> KeyframeValue<V> {
    pub fn new(offset: f64, value: V) -> Self {
        Self {
            offset,
            value: Some(value),
            easing: None,
        }
    }
    pub fn underlying(offset: f64) -> Self {
        Self {
            offset,
            value: None,
            easing: None,
        }
    }
}

/// Endpoints and progress for typed value interpolation by the caller.
pub struct PropertySample<V = String> {
    pub property: String,
    pub from: Option<V>,
    pub to: Option<V>,
    pub progress: f64,
    /// The host applies this parsed timing function to interval-local progress.
    pub easing: Option<String>,
}

/// The sampling caller explicitly selects endpoint semantics. This never
/// changes playback, pending tasks, or committed event history.
impl<E: AsRef<EffectTiming>> AnimationState<E> {
    /// Create an idle animation. The host attaches its effect and starts playback.
    pub fn new(now: Instant) -> Self {
        let id = NEXT_ANIMATION_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("animation identity exhausted");
        Self {
            id: AnimationId(id),
            phase: AnimationPhase::Before,
            css_phase: CssPhase::Idle,
            phase_elapsed: 0.0,
            iteration_events: false,
            css_iteration: None,
            anchor: now,
            start_time: None,
            hold_time: None,
            previous_current_time: None,
            rate: 1.0,
            effect: None,
            pending_cancel: None,
            pending: PendingOperation::None,
            timeline: TimelineState::Active,
            finish_state: FinishState::Unfinished,
            cycle: 0,
            ready_generation: 0,
            rejected_ready_generation: None,
            finished_generation: 0,
        }
    }
    pub fn notification(&self, kind: PlaybackNotificationKind) -> PlaybackNotification {
        PlaybackNotification {
            kind,
            cycle: self.cycle,
            ready: self.ready_generation,
            finished: self.finished_generation,
            ready_update: if kind == PlaybackNotificationKind::Ready {
                ReadyPromiseUpdate::Resolve
            } else {
                ReadyPromiseUpdate::Unchanged
            },
        }
    }
    pub fn accepts(&self, notification: PlaybackNotification) -> bool {
        self.cycle == notification.cycle
            && (notification.kind != PlaybackNotificationKind::Ready
                || self.ready_generation == notification.ready)
            && (!matches!(
                notification.kind,
                PlaybackNotificationKind::Finish | PlaybackNotificationKind::Reset
            ) || self.finished_generation == notification.finished)
    }
    pub fn finished_generation(&self) -> u64 {
        self.finished_generation
    }
    pub fn finish_notification_committed(&self) -> bool {
        self.finish_state == FinishState::Notified
    }
    pub fn finish_notification_is_pending(&self, now: Instant) -> bool {
        !self.finish_notification_committed()
            && !self.is_pending()
            && self.play_state(now) == "finished"
    }
    pub fn commit_finish_notification(&mut self, now: Instant) -> bool {
        if !self.finish_notification_is_pending(now) {
            return false;
        }
        self.finish_state = FinishState::Notified;
        true
    }
    pub fn ready_generation(&self) -> u64 {
        self.ready_generation
    }
    pub fn rejected_ready_generation(&self) -> Option<u64> {
        self.rejected_ready_generation
    }
    pub fn id(&self) -> AnimationId {
        self.id
    }
    pub fn start_millis(&self, origin: Instant) -> Option<f64> {
        Some((signed_seconds(self.anchor, origin) + self.start_time?) * 1000.0)
    }
    pub fn playback_rate(&self) -> f64 {
        self.rate
    }
    pub fn has_start_time(&self) -> bool {
        self.start_time.is_some()
    }
    pub fn is_paused(&self) -> bool {
        self.start_time.is_none() && self.hold_time.is_some()
    }
    pub fn is_idle(&self) -> bool {
        self.start_time.is_none() && self.hold_time.is_none() && !self.is_pending()
    }
    pub fn is_pending(&self) -> bool {
        self.pending != PendingOperation::None
    }
    pub fn timeline_attached(&self) -> bool {
        self.timeline.is_active()
    }
    pub fn timeline(&self) -> TimelineState {
        self.timeline
    }
    pub fn committed_phase(&self) -> AnimationPhase {
        self.phase
    }
    /// CSS admission starts at the timeline origin without a pending play task.
    pub fn css(now: Instant, effect: E) -> Self {
        let mut state = Self::new(now);
        state.start_time = Some(0.0);
        state.effect = Some(Rc::new(RefCell::new(effect)));
        state
    }
    pub fn effect(&self) -> Option<&Rc<RefCell<E>>> {
        self.effect.as_ref()
    }
    pub fn replace_effect(
        &mut self,
        effect: Option<Rc<RefCell<E>>>,
        now: Instant,
    ) -> Option<Rc<RefCell<E>>> {
        self.preserve_current_time_on_timing_change(now);
        let previous = std::mem::replace(&mut self.effect, effect);
        self.update_finished_state(now, FinishedStateUpdate::Continuous);
        previous
    }
    fn effect_timing(&self) -> Option<Ref<'_, EffectTiming>> {
        self.effect()
            .map(|effect| Ref::map(effect.borrow(), AsRef::as_ref))
    }
    pub fn sample(&self, now: Instant) -> AnimationSample {
        AnimationSample {
            id: self.id,
            phase: self.current_phase(now),
            play_state: self.play_state(now),
            local_time: self.current_seconds(now),
            progress: self.progress(now),
            pending: self.is_pending(),
        }
    }
    /// Controls playback without consuming any lifecycle notifications.
    pub fn command(
        &mut self,
        command: AnimationCommand,
        now: Instant,
    ) -> Result<CommandOutcome, InvalidPlaybackState> {
        let was_pending = self.is_pending();
        let was_idle = self.is_idle();
        let generation = self.ready_generation;
        if !self.apply_command(command, now) {
            return Err(InvalidPlaybackState);
        }
        match command {
            AnimationCommand::SetStartTime { .. } => {
                self.update_finished_state(now, FinishedStateUpdate::Seek);
            }
            AnimationCommand::Seek(_) | AnimationCommand::Finish | AnimationCommand::SetRate(_) => {
            }
            _ => self.update_finished_state(now, FinishedStateUpdate::Continuous),
        }
        Ok(CommandOutcome {
            cancellation: (command == AnimationCommand::Cancel && !was_idle).then_some(self.cycle),
            ready: if self.is_pending() && self.ready_generation != generation {
                ReadyPromiseUpdate::Pending
            } else if was_pending && !self.is_pending() {
                match command {
                    AnimationCommand::Cancel => ReadyPromiseUpdate::Reject,
                    // An already-running play request can drop its pending
                    // task before returning without settling the promise.
                    AnimationCommand::Play => ReadyPromiseUpdate::Unchanged,
                    _ => ReadyPromiseUpdate::Resolve,
                }
            } else {
                ReadyPromiseUpdate::Unchanged
            },
            finished: if command == AnimationCommand::Cancel && !was_idle {
                FinishedPromiseUpdate::RejectAndRenew
            } else if command == AnimationCommand::Finish
                && !self.is_pending()
                && self.play_state(now) == "finished"
            {
                FinishedPromiseUpdate::Resolve
            } else {
                FinishedPromiseUpdate::Unchanged
            },
        })
    }
    fn apply_command(&mut self, command: AnimationCommand, now: Instant) -> bool {
        match command {
            AnimationCommand::Play => return self.play(now),
            AnimationCommand::Pause => return self.pause(now),
            AnimationCommand::Cancel => self.cancel(now),
            AnimationCommand::Finish => return self.finish(now),
            AnimationCommand::Seek(local) => self.seek_current_time(now, local),
            AnimationCommand::SetRate(rate) => {
                self.set_rate(now, rate);
                // The playbackRate setter sets the current time again; like
                // seek, that synchronously completes a pending pause.
                if self.pending == PendingOperation::Pause
                    && self.timeline != TimelineState::None
                    && let Some(local) = self.current_seconds(now)
                {
                    self.hold_position(Some(local));
                    self.pending = PendingOperation::None;
                }
            }
            AnimationCommand::Reverse => {
                let rate = self.rate;
                self.set_rate(now, -rate);
                if !self.timeline.is_active() || !self.play_internal(now, PlayMode::Reverse) {
                    self.set_rate(now, rate);
                    return false;
                }
            }
            AnimationCommand::SetTimeline(timeline) => {
                let attached = timeline.is_active();
                if self.timeline.is_active() && !attached {
                    self.phase_elapsed = self.active_elapsed(now).as_secs_f64();
                }
                if self.timeline.is_active() != attached && self.has_start_time() {
                    self.hold_time = None;
                }
                self.timeline = timeline;
            }
            AnimationCommand::SetStartTime { origin, seconds } => {
                let previous = if seconds.is_some() && !self.timeline.is_active() {
                    None
                } else {
                    self.current_seconds(now)
                };
                self.pending = PendingOperation::None;
                self.anchor = now;
                self.start_time = seconds.map(|start| signed_seconds(origin, now) + start);
                self.hold_time = previous.filter(|_| seconds.is_none() || self.rate == 0.0);
            }
        }
        true
    }

    fn seek_current_time(&mut self, now: Instant, local: f64) {
        if !self.timeline.is_active() || self.pending == PendingOperation::Pause {
            self.hold_position(Some(local));
            if self.pending == PendingOperation::Pause {
                self.pending = PendingOperation::None;
            }
        } else {
            self.seek_position(now, local);
        }
        self.update_finished_state(now, FinishedStateUpdate::Seek);
    }

    fn seek_position(&mut self, now: Instant, local: f64) {
        // A natural finish can be sampled before the next Document tick.
        // Treat its boundary like any already resolved hold.
        self.update_finished_state(now, FinishedStateUpdate::Continuous);
        if self.start_time.is_none() || self.rate == 0.0 || self.hold_time.is_some() {
            self.hold_time = Some(local);
        } else {
            self.set_running_position(now, local);
        }
    }

    fn hold_position(&mut self, local: Option<f64>) {
        self.start_time = None;
        self.hold_time = local;
    }

    fn set_running_position(&mut self, now: Instant, local: f64) {
        self.anchor = now;
        self.start_time = Some(if self.rate == 0.0 {
            0.0
        } else {
            -local / self.rate
        });
        self.hold_time = (self.rate == 0.0).then_some(local);
    }

    /// Preserve numeric start time when changing the timeline's origin.
    pub fn rebase_timeline(&mut self, previous: Instant, next: Instant) {
        if let Some(start) = &mut self.start_time {
            *start += signed_seconds(next, previous);
            self.hold_time = None;
            self.previous_current_time = None;
        }
    }

    fn set_rate(&mut self, now: Instant, rate: f64) {
        let local = self.current_seconds(now);
        self.rate = rate;
        if let Some(local) = local {
            if rate == 0.0 || !self.has_start_time() {
                self.hold_time = Some(local);
            } else {
                self.set_running_position(now, local);
            }
            self.update_finished_state(now, FinishedStateUpdate::Seek);
        }
    }

    fn boundary(&self, local: f64) -> Option<f64> {
        if self.rate > 0.0 {
            let end = self.end_time();
            compare_time(local, end).is_ge().then_some(end)
        } else if self.rate < 0.0 && compare_time(local, 0.0).is_le() {
            Some(0.0)
        } else {
            None
        }
    }

    fn is_finished_at(&self, local: f64) -> bool {
        self.boundary(local).is_some()
    }
    pub fn preserve_current_time_on_timing_change(&mut self, now: Instant) {
        self.previous_current_time = self.current_seconds(now);
    }

    fn limit_position(&self, advancing: f64) -> Option<f64> {
        self.boundary(advancing).map(|boundary| {
            let previous = self.previous_current_time.unwrap_or(boundary);
            if self.rate > 0.0 {
                boundary.max(previous)
            } else {
                boundary.min(previous)
            }
        })
    }

    fn update_finished_state(&mut self, now: Instant, update: FinishedStateUpdate) {
        if let Some(advancing) = self.timeline_position(now)
            && !self.is_pending()
            && self.rate != 0.0
        {
            match update {
                FinishedStateUpdate::Seek => {
                    let local = self.hold_time.unwrap_or(advancing);
                    if self.is_finished_at(local) {
                        self.hold_time = Some(local);
                    } else if self.hold_time.is_some() {
                        self.set_running_position(now, local);
                    }
                }
                FinishedStateUpdate::Continuous => self.hold_time = self.limit_position(advancing),
            }
        }
        self.previous_current_time = self.hold_time.or_else(|| self.timeline_position(now));
    }
    fn phase_boundaries(&self) -> (f64, f64) {
        self.effect_timing()
            .map_or((0.0, 0.0), |timing| timing.phase_boundaries())
    }
    /// CSS play-state uses the same pending operations without auto-rewinding.
    pub fn set_css_paused(&mut self, paused: bool, now: Instant) {
        if paused {
            self.pause(now);
        } else if self.play_state(now) == "paused" {
            self.play_internal(now, PlayMode::CssUnpause);
        }
        self.update_finished_state(now, FinishedStateUpdate::Continuous);
    }

    pub fn set_iteration_events(&mut self, enabled: bool) {
        self.iteration_events = enabled;
        if !enabled {
            self.css_iteration = None;
        }
    }

    /// Commit playback notifications; only a Document tick commits CSS phase history.
    pub fn advance(&mut self, now: Instant, mode: AdvanceMode) -> Vec<AnimationEvent> {
        let mut events = Vec::new();
        if mode == AdvanceMode::Tick && self.commit_pending(now) {
            events.push(AnimationEvent::Playback(
                self.notification(PlaybackNotificationKind::Ready),
            ));
        }
        self.update_finished_state(now, FinishedStateUpdate::Continuous);
        let cancellation = self.pending_cancel.take();
        if let Some(cancel) = cancellation {
            let mut notification = self.notification(PlaybackNotificationKind::Cancel);
            notification.ready_update = cancel.ready;
            events.push(AnimationEvent::Playback(notification));
        }
        let next = if self.is_idle() {
            CssPhase::Idle
        } else if self.is_pending() && matches!(self.css_phase, CssPhase::Idle | CssPhase::Pending)
        {
            CssPhase::Pending
        } else if self.current_seconds(now).is_none() {
            CssPhase::Idle
        } else {
            match self.current_phase(now) {
                AnimationPhase::Before => CssPhase::Before,
                AnimationPhase::Active => CssPhase::Active,
                AnimationPhase::After => CssPhase::After,
            }
        };
        let (start, end) = self.effect_timing().map_or((0.0, 0.0), |timing| {
            let (before, after) = timing.phase_boundaries();
            (
                timing.active_elapsed(before).as_secs_f64(),
                timing.active_elapsed(after).as_secs_f64(),
            )
        });
        use CssPhase::{Active, After, Before, Idle, Pending};
        // CSS phases include unresolved and pending playback. Ordinary reads
        // never commit this history; commands in one task coalesce at a tick.
        if mode == AdvanceMode::Tick || self.is_idle() {
            let iteration = if self.iteration_events && next == Active && !self.is_pending() {
                self.effect_timing().map(|timing| {
                    timing
                        .iteration_position(AnimationPhase::Active, self.active_elapsed(now))
                        .0
                })
            } else {
                None
            };
            if let (Some(previous), Some(current)) = (self.css_iteration, iteration)
                && previous != current
                && let Some(timing) = self.effect_timing()
                && !timing.duration_infinite
            {
                let boundary = if previous > current {
                    current + 1.0
                } else {
                    current
                };
                events.push(AnimationEvent::Iteration {
                    elapsed: (boundary - timing.iteration_start) * timing.duration.as_secs_f64(),
                });
            }
            self.css_iteration = iteration;
            if self.css_phase == Idle && next != Idle {
                events.push(AnimationEvent::Run { elapsed: start });
            }
            let mut emit = |kind, elapsed| events.push(AnimationEvent::Phase { kind, elapsed });
            match (self.css_phase, next) {
                (Idle | Pending | Before, Active) => emit(PhaseEvent::Start, start),
                (Idle | Pending | Before, After) => {
                    emit(PhaseEvent::Start, start);
                    emit(PhaseEvent::End, end);
                }
                (Active, Before) => emit(PhaseEvent::End, start),
                (Active, After) => emit(PhaseEvent::End, end),
                (After, Active) => emit(PhaseEvent::Start, end),
                (After, Before) => {
                    emit(PhaseEvent::Start, end);
                    emit(PhaseEvent::End, start);
                }
                (Pending | Before | Active, Idle) => emit(
                    PhaseEvent::Cancel,
                    cancellation.map_or(self.phase_elapsed, |cancel| cancel.elapsed),
                ),
                _ => {}
            }
            self.css_phase = next;
            if next != Idle && next != Pending {
                self.phase = self.current_phase(now);
                self.phase_elapsed = self.active_elapsed(now).as_secs_f64();
            }
        }
        if self.is_idle() {
            return events;
        }
        let finished = !self.is_pending() && self.play_state(now) == "finished";
        if finished && self.finish_state == FinishState::Unfinished {
            self.finish_state = FinishState::Pending;
            events.push(AnimationEvent::Playback(
                self.notification(PlaybackNotificationKind::Finish),
            ));
        } else if !finished && self.reset_finish_notification() {
            events.push(AnimationEvent::Playback(
                self.notification(PlaybackNotificationKind::Reset),
            ));
        }
        events
    }
    fn reset_finish_notification(&mut self) -> bool {
        if self.finish_state == FinishState::Unfinished {
            return false;
        }
        self.finish_state = FinishState::Unfinished;
        self.finished_generation = self.finished_generation.wrapping_add(1);
        true
    }
    /// Document retirement discards pending work without dispatching into a dead owner.
    pub fn retire(&mut self, now: Instant) {
        self.cancel(now);
        self.timeline = TimelineState::None;
        self.pending_cancel = None;
        self.css_phase = CssPhase::Idle;
    }
    pub fn end_time(&self) -> f64 {
        self.effect_timing().map_or(0.0, |timing| timing.end_time())
    }
    fn timeline_position(&self, now: Instant) -> Option<f64> {
        if !self.timeline.is_active() {
            return None;
        }
        // A delayed CSS change must not move an already sampled anchor back.
        Some(
            (now.saturating_duration_since(self.anchor).as_secs_f64() - self.start_time?)
                * self.rate,
        )
    }
    pub fn current_seconds(&self, now: Instant) -> Option<f64> {
        let Some(advancing) = self.timeline_position(now) else {
            return self.hold_time;
        };
        if self.rate == 0.0 || (self.is_pending() && self.hold_time.is_some()) {
            return self.hold_time.or(Some(advancing));
        }
        // Sampling can precede the tick that commits the boundary. Use the
        // same rule here without consuming any playback notification.
        self.limit_position(advancing).or(Some(advancing))
    }
    fn active_elapsed(&self, now: Instant) -> Duration {
        self.effect_timing().map_or(Duration::ZERO, |timing| {
            timing.active_elapsed(self.current_seconds(now).unwrap_or(0.0))
        })
    }
    pub fn current_phase(&self, now: Instant) -> AnimationPhase {
        phase_at(
            self.current_seconds(now).unwrap_or(0.0),
            self.phase_boundaries(),
            self.rate,
        )
    }

    pub fn play_state(&self, now: Instant) -> &'static str {
        if self.is_idle() {
            "idle"
        } else if self.pending == PendingOperation::Pause
            || (self.pending != PendingOperation::Play && self.is_paused())
        {
            "paused"
        } else if self
            .current_seconds(now)
            .is_some_and(|local| self.is_finished_at(local))
        {
            "finished"
        } else {
            "running"
        }
    }
    pub fn pause(&mut self, now: Instant) -> bool {
        if self.pending == PendingOperation::Pause || self.play_state(now) == "paused" {
            return true;
        }
        let current = self.current_seconds(now);
        let local = current.unwrap_or_else(|| {
            if self.rate < 0.0 {
                self.end_time()
            } else {
                0.0
            }
        });
        if !local.is_finite() {
            return false;
        }
        // A running clock is frozen when the pause task commits, not when
        // pause() is called. Idle animations need an initial hold immediately.
        if current.is_none() {
            self.hold_position(Some(local));
        }
        self.queue_pending(PendingOperation::Pause);
        true
    }
    pub fn play(&mut self, now: Instant) -> bool {
        self.play_internal(now, PlayMode::Play)
    }
    fn play_internal(&mut self, now: Instant, mode: PlayMode) -> bool {
        let local = self.current_seconds(now);
        let rewind = mode != PlayMode::CssUnpause
            && local.is_none_or(|time| {
                if self.rate < 0.0 {
                    time <= 0.0 || time > self.end_time()
                } else {
                    time < 0.0 || time >= self.end_time()
                }
            });
        if rewind {
            let local = if self.rate < 0.0 {
                self.end_time()
            } else {
                0.0
            };
            if !local.is_finite() {
                return false;
            }
            self.cycle = self.cycle.wrapping_add(1);
            self.hold_position(Some(local));
        }
        // A zero-rate animation can be running with both a start and a hold.
        // A resolved hold needs a new pending play operation, even when its
        // position did not rewind. Repeated calls keep the pending ready promise.
        if self.hold_time.is_some() {
            self.start_time = None;
        }
        if self.hold_time.is_none()
            && self.pending != PendingOperation::Pause
            && mode != PlayMode::Reverse
        {
            self.pending = PendingOperation::None;
            return true;
        }
        self.queue_pending(PendingOperation::Play);
        true
    }
    fn queue_pending(&mut self, operation: PendingOperation) {
        if !self.is_pending() {
            self.ready_generation = self.ready_generation.wrapping_add(1);
        }
        self.pending = operation;
    }
    pub fn commit_pending(&mut self, now: Instant) -> bool {
        if !self.is_pending() || !self.timeline.is_active() {
            return false;
        }
        let pause = self.pending == PendingOperation::Pause;
        let local = self.current_seconds(now);
        if pause {
            self.hold_position(local);
        } else if let Some(local) = local {
            self.set_running_position(now.max(self.anchor), local);
        }
        self.pending = PendingOperation::None;
        self.update_finished_state(now, FinishedStateUpdate::Continuous);
        true
    }
    pub fn cancel(&mut self, now: Instant) {
        if self.is_idle() {
            return;
        }
        let elapsed = self.active_elapsed(now).as_secs_f64();
        let ready = if self.is_pending() {
            self.rejected_ready_generation = Some(self.ready_generation);
            self.ready_generation = self.ready_generation.wrapping_add(1);
            ReadyPromiseUpdate::Reject
        } else {
            ReadyPromiseUpdate::Unchanged
        };
        self.pending_cancel = Some(PendingCancel { ready, elapsed });
        self.cycle = self.cycle.wrapping_add(1);
        self.reset_finish_notification();
        self.hold_position(None);
        self.previous_current_time = None;
        self.pending = PendingOperation::None;
    }
    pub fn finish(&mut self, now: Instant) -> bool {
        let end = self.end_time();
        if (self.rate > 0.0 && !end.is_finite()) || self.rate == 0.0 {
            return false;
        }
        let local = if self.rate < 0.0 { 0.0 } else { end };
        if !self.timeline.is_active() {
            self.hold_position(Some(local));
        } else {
            self.seek_position(now, local);
            if self.start_time.is_none() || self.pending == PendingOperation::Pause {
                self.set_running_position(now, local);
            }
            self.pending = PendingOperation::None;
        }
        self.update_finished_state(now, FinishedStateUpdate::Seek);
        true
    }
    pub fn is_current(&self, now: Instant) -> bool {
        self.effect.is_some()
            && !self.is_idle()
            && self.current_seconds(now).is_some()
            && match self.current_phase(now) {
                AnimationPhase::Active => self.play_state(now) != "finished",
                AnimationPhase::Before => self.rate > 0.0,
                AnimationPhase::After => self.rate < 0.0,
            }
    }
    pub fn is_in_effect(&self, now: Instant) -> bool {
        !self.is_idle()
            && self.current_seconds(now).is_some()
            && self
                .effect_timing()
                .is_some_and(|timing| timing.fills(self.current_phase(now)))
    }
    pub fn is_relevant(&self, now: Instant) -> bool {
        self.is_current(now) || self.is_in_effect(now)
    }
    pub fn progress(&self, now: Instant) -> Option<EffectProgress> {
        self.progress_for_sample(now, SamplingMode::Presentation)
    }
    /// commitStyles includes the exact effect endpoints, but not times beyond
    /// them. This is deliberately separate from display fill semantics.
    pub fn progress_for_sample(&self, now: Instant, mode: SamplingMode) -> Option<EffectProgress> {
        let local = self.current_seconds(now)?;
        self.effect_timing()?.progress_at(local, self.rate, mode)
    }
    /// Infinite effects remain registered for demand sampling, even though
    /// their next lifecycle boundary is absent and no timer should be armed.
    pub fn needs_timeline_service(&self, now: Instant) -> bool {
        self.timeline.is_active()
            && (self.next_deadline(now).is_some()
                || (!self.is_idle()
                    && !self.is_paused()
                    && self.rate != 0.0
                    && self.play_state(now) == "running"))
    }
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.timeline.is_active() {
            return None;
        }
        if self.is_pending() {
            return self.timeline.is_active().then_some(now);
        }
        if self.is_idle() {
            return None;
        }
        // Even a paused effect can have a newly observed phase. Commit it once
        // on the next Document turn; a stable paused effect has no timer.
        if self.is_paused() || self.rate == 0.0 {
            return (self.current_seconds(now).is_some() && self.phase != self.current_phase(now))
                .then_some(now);
        }
        // An overdue wake is necessary until the phase/finish notification has
        // been committed. Afterwards neither playback direction may re-arm it.
        if self.play_state(now) == "finished"
            && self.finish_state != FinishState::Unfinished
            && self.phase == self.current_phase(now)
        {
            return None;
        }
        let (before, after) = self.phase_boundaries();
        let boundary = if self.rate < 0.0 {
            match self.phase {
                AnimationPhase::After => after,
                AnimationPhase::Active => before,
                AnimationPhase::Before => 0.0,
            }
        } else {
            match self.phase {
                AnimationPhase::Before => before,
                AnimationPhase::Active => after,
                AnimationPhase::After => self.end_time(),
            }
        };
        let boundary = self
            .next_iteration_boundary(before, after)
            .unwrap_or(boundary);
        let wait = self.start_time? + CssTime::from_seconds(boundary)?.seconds() / self.rate;
        self.anchor
            .checked_add(Duration::try_from_secs_f64(wait.max(0.0)).ok()?)
    }

    fn next_iteration_boundary(&self, before: f64, after: f64) -> Option<f64> {
        let current = self.css_iteration?;
        let timing = self.effect_timing()?;
        if timing.duration.is_zero() || timing.duration_infinite || current + 1.0 == current {
            return None;
        }
        let reverse = self.rate < 0.0;
        let next = if reverse { current } else { current + 1.0 };
        let boundary = timing.delay.seconds()
            + (next - timing.iteration_start) * timing.duration.as_secs_f64();
        if compare_time(boundary, before).is_le() || compare_time(boundary, after).is_ge() {
            return None;
        }
        // At the exact boundary the sample still belongs to the later
        // iteration. For reverse playback, wake just after crossing it.
        Some(if reverse { boundary - 1e-9 } else { boundary })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackNotificationKind {
    Ready,
    Finish,
    Cancel,
    Reset,
    Release,
}
impl PlaybackNotificationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Finish => "finish",
            Self::Cancel => "cancel",
            Self::Reset => "reset",
            Self::Release => "release",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackNotification {
    pub kind: PlaybackNotificationKind,
    cycle: u64,
    ready: u64,
    finished: u64,
    ready_update: ReadyPromiseUpdate,
}
impl PlaybackNotification {
    /// Commands and deferred native cancellation publish the same operation.
    /// The host can apply its promise actions once without suppressing the event.
    pub fn promise_update(self) -> Option<CommandOutcome> {
        match self.kind {
            PlaybackNotificationKind::Cancel => Some(CommandOutcome {
                ready: self.ready_update,
                finished: FinishedPromiseUpdate::RejectAndRenew,
                cancellation: Some(self.cycle),
            }),
            PlaybackNotificationKind::Ready => Some(CommandOutcome {
                ready: self.ready_update,
                finished: FinishedPromiseUpdate::Unchanged,
                cancellation: None,
            }),
            _ => None,
        }
    }
    /// Native cancellation follows the same ready contract as a JS command.
    pub fn ready_update(self) -> ReadyPromiseUpdate {
        self.ready_update
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationCommand {
    Play,
    Pause,
    Cancel,
    Finish,
    Seek(f64),
    SetRate(f64),
    Reverse,
    SetTimeline(TimelineState),
    SetStartTime {
        origin: Instant,
        seconds: Option<f64>,
    },
}
/// The ready-promise transition belongs to the accepted playback operation.
/// Hosts must not infer it from a method name or replace an existing pending promise.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadyPromiseUpdate {
    Unchanged,
    Pending,
    Resolve,
    Reject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinishedPromiseUpdate {
    Unchanged,
    Resolve,
    RejectAndRenew,
}

/// Immediate host actions of an accepted command. Timed playback and CSS
/// notifications remain in advance(); a host must not recreate command rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub struct CommandOutcome {
    pub ready: ReadyPromiseUpdate,
    pub finished: FinishedPromiseUpdate,
    /// Identity of the cancellation whose promises these actions settle.
    pub cancellation: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidPlaybackState;
impl std::fmt::Display for InvalidPlaybackState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the playback operation is invalid in the current animation state")
    }
}
impl std::error::Error for InvalidPlaybackState {}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdvanceMode {
    /// Observe playback notifications without committing CSS phases or pending play tasks.
    Observe,
    /// Service the timeline, including pending play tasks.
    Tick,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhaseEvent {
    Start,
    End,
    Cancel,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationEvent {
    Run { elapsed: f64 },
    Iteration { elapsed: f64 },
    Phase { kind: PhaseEvent, elapsed: f64 },
    Playback(PlaybackNotification),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationSample {
    pub id: AnimationId,
    pub phase: AnimationPhase,
    pub play_state: &'static str,
    pub local_time: Option<f64>,
    pub progress: Option<EffectProgress>,
    pub pending: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_late_scheduler_still_services_a_committed_active_phase() {
        let now = Instant::now();
        let mut effect = AnimationState::css(
            now,
            EffectTiming {
                duration: Duration::from_millis(80),
                delay: CssTime::from_seconds(-0.04).unwrap(),
                ..EffectTiming::default()
            },
        );
        effect.phase = AnimationPhase::Active;
        assert_eq!(
            effect.current_phase(now + Duration::from_secs(10)),
            AnimationPhase::After
        );
        assert_eq!(
            effect.next_deadline(now + Duration::from_secs(10)),
            Some(now + Duration::from_millis(40))
        );
        effect.set_running_position(now + Duration::from_secs(10), 0.04);
        assert_eq!(
            effect.next_deadline(now + Duration::from_secs(10)),
            Some(now + Duration::from_secs(10))
        );
    }

    #[test]
    fn an_earlier_sample_does_not_rewind_the_latest_start_mapping() {
        let now = Instant::now();
        let mut state = AnimationState::css(
            now,
            EffectTiming {
                duration: Duration::from_secs(2),
                ..EffectTiming::default()
            },
        );
        let earlier = now - Duration::from_millis(20);
        assert_eq!(state.current_seconds(earlier), Some(0.0));
        let _ = state
            .command(
                AnimationCommand::SetStartTime {
                    origin: now,
                    seconds: Some(1.0),
                },
                now,
            )
            .unwrap();
        assert_eq!(state.current_seconds(now), Some(-1.0));
        let _ = state.command(AnimationCommand::Seek(0.5), now).unwrap();
        assert_eq!(state.current_seconds(earlier), Some(0.5));
    }
}
