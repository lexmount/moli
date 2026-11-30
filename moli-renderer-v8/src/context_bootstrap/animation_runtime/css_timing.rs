pub(crate) use crate::style_engine::CssAnimationPhase as Phase;
use crate::style_engine::CssAnimationTiming;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AnimationEvent {
    pub(crate) name: &'static str,
    pub(crate) elapsed_time: f64,
}

impl AnimationEvent {
    pub(crate) fn cancel(elapsed_time: f64) -> Self {
        Self {
            name: "animationcancel",
            elapsed_time,
        }
    }
}

impl CssAnimationTiming {
    pub(crate) fn active_time(self, current_time: f64) -> f64 {
        (current_time - self.delay).clamp(0.0, self.active_duration)
    }

    pub(crate) fn next_boundary(self, phase: Phase, rate: f64) -> Option<f64> {
        let end = self.active_after_boundary();
        let start = self.delay.clamp(0.0, self.end_time());
        match (phase, rate.is_sign_negative()) {
            (_, _) if rate == 0.0 => None,
            (Phase::After, true) => Some(end),
            (Phase::Active { iteration }, true) => {
                Some((self.delay + iteration * self.iteration_duration).max(start))
            }
            (Phase::Before, true) => Some(0.0),
            (Phase::Before, false) => Some(start),
            (Phase::Active { iteration }, false) => {
                let next_iteration = self.delay + (iteration + 1.0) * self.iteration_duration;
                Some(next_iteration.min(end))
            }
            (Phase::After | Phase::Idle, _) => None,
        }
        .filter(|boundary| boundary.is_finite())
    }

    pub(crate) fn events(
        self,
        previous_phase: Phase,
        phase: Phase,
        current_time: f64,
    ) -> impl Iterator<Item = AnimationEvent> {
        use Phase::*;

        let interval_start = self.start_elapsed_time();
        let interval_end = self.end_elapsed_time();
        let events = match (previous_phase, phase) {
            (Idle | Before, Active { .. }) => [Some(start(interval_start)), None],
            (Idle | Before, After) => [Some(start(interval_start)), Some(end(interval_end))],
            (Active { .. }, Before) => [Some(end(interval_start)), None],
            (
                Active {
                    iteration: previous,
                },
                Active { iteration },
            ) if previous != iteration => {
                let boundary = if iteration < previous {
                    iteration + 1.0
                } else {
                    iteration
                };
                [
                    Some(AnimationEvent {
                        name: "animationiteration",
                        elapsed_time: boundary * self.iteration_duration,
                    }),
                    None,
                ]
            }
            (Active { .. }, After) => [Some(end(interval_end)), None],
            (After, Active { .. }) => [Some(start(interval_end)), None],
            (After, Before) => [Some(start(interval_end)), Some(end(interval_start))],
            (Before | Active { .. }, Idle) => [
                Some(AnimationEvent::cancel(self.active_time(current_time))),
                None,
            ],
            _ => [None, None],
        };
        events.into_iter().flatten()
    }

    pub(crate) fn end_elapsed_time(self) -> f64 {
        self.active_time(self.end_time())
    }
}

fn start(elapsed_time: f64) -> AnimationEvent {
    AnimationEvent {
        name: "animationstart",
        elapsed_time,
    }
}

fn end(elapsed_time: f64) -> AnimationEvent {
    AnimationEvent {
        name: "animationend",
        elapsed_time,
    }
}
