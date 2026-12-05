use super::{AnimationEvent, AnimationState, PhaseEvent};
use crate::{AnimationPhase, EffectTiming};
use std::time::Instant;

// CSS event history is distinct from the effect's three sampling phases.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum CssPhase {
    #[default]
    Idle,
    Pending,
    Before,
    Active,
    After,
}

#[derive(Debug, Default)]
pub(super) struct CssPhaseObserver {
    phase: CssPhase,
    pub(super) elapsed: f64,
    pub(super) iteration_events: bool,
    pub(super) iteration: Option<f64>,
}

impl CssPhaseObserver {
    pub(super) fn advance<E: AsRef<EffectTiming>>(
        &mut self,
        playback: &AnimationState<E>,
        now: Instant,
        phase: Option<AnimationPhase>,
        events: &mut Vec<AnimationEvent>,
    ) {
        use CssPhase::{Active, After, Before, Idle, Pending};
        let next = if playback.is_pending() && matches!(self.phase, Idle | Pending) {
            Pending
        } else {
            match phase {
                Some(AnimationPhase::Before) => Before,
                Some(AnimationPhase::Active) => Active,
                Some(AnimationPhase::After) => After,
                None => Idle,
            }
        };
        let (start, end) = playback.effect_timing().map_or((0.0, 0.0), |timing| {
            let (before, after) = timing.phase_boundaries();
            (
                timing.active_elapsed(before).as_secs_f64(),
                timing.active_elapsed(after).as_secs_f64(),
            )
        });
        let iteration = if self.iteration_events && next == Active && !playback.is_pending() {
            playback.effect_timing().map(|timing| {
                timing
                    .iteration_position(AnimationPhase::Active, playback.active_elapsed(now))
                    .0
            })
        } else {
            None
        };
        if let (Some(previous), Some(current)) = (self.iteration, iteration)
            && previous != current
            && let Some(timing) = playback.effect_timing()
        {
            let boundary = if previous > current {
                current + 1.0
            } else {
                current
            };
            if let Some(elapsed) = timing.iteration_elapsed(boundary) {
                events.push(AnimationEvent::Iteration {
                    elapsed: elapsed.as_secs_f64(),
                });
            }
        }
        self.iteration = iteration;
        if self.phase == Idle && next != Idle {
            events.push(AnimationEvent::Run { elapsed: start });
        }
        let mut emit = |kind, elapsed| events.push(AnimationEvent::Phase { kind, elapsed });
        match (self.phase, next) {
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
            (Pending | Before | Active, Idle) => emit(PhaseEvent::Cancel, self.elapsed),
            _ => {}
        }
        self.phase = next;
        if !matches!(next, Pending | Idle) {
            self.elapsed = playback.active_elapsed(now).as_secs_f64();
        }
    }
}
