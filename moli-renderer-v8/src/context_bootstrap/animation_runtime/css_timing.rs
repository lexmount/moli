use crate::style_engine::CssAnimationTiming;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Phase {
    Idle,
    Before,
    Active { iteration: f64 },
    After,
}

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

    pub(crate) fn phase(self, current_time: f64) -> Phase {
        if current_time < self.delay.clamp(0.0, self.end_time()) {
            Phase::Before
        } else if current_time >= self.end_time() {
            Phase::After
        } else {
            Phase::Active {
                iteration: ((current_time - self.delay) / self.iteration_duration).floor(),
            }
        }
    }

    pub(crate) fn next_boundary(self, current_time: f64) -> Option<f64> {
        match self.phase(current_time) {
            Phase::Before => Some(self.delay.clamp(0.0, self.end_time())),
            Phase::Active { iteration } => {
                let next_iteration = self.delay + (iteration + 1.0) * self.iteration_duration;
                Some(next_iteration.min(self.end_time()))
            }
            Phase::After | Phase::Idle => None,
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
        let interval_end = (self.end_time() - self.delay).clamp(0.0, self.active_duration);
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
