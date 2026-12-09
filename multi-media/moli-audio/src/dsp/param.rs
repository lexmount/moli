use super::render::Block;
use std::ops::RangeInclusive;
use std::sync::Arc;

pub struct AutomationEvent {
    pub time: f64,
    pub value: f64,
    pub kind: AutomationKind,
}

#[derive(Clone)]
pub enum AutomationKind {
    SetValue,
    LinearRamp {
        initial_value: f64,
    },
    ExponentialRamp {
        initial_value: f64,
    },
    SetTarget {
        time_constant: f32,
    },
    ValueCurve {
        values: Arc<[f32]>,
        duration: f64,
        end_time: f64,
    },
}

impl AutomationKind {
    fn ramp(&self) -> Option<(f64, bool)> {
        match *self {
            Self::LinearRamp { initial_value } => Some((initial_value, false)),
            Self::ExponentialRamp { initial_value } => Some((initial_value, true)),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum Curve {
    Constant(f64),
    Ramp {
        from: f64,
        to: f64,
        end: f64,
        exponential: bool,
    },
    Target {
        from: f64,
        to: f64,
        time_constant: f64,
    },
    Values {
        values: Arc<[f32]>,
        duration: f64,
    },
}

#[derive(Clone)]
struct Segment {
    start: f64,
    curve: Curve,
}

impl Segment {
    fn step(start: f64, value: f64) -> Self {
        Self {
            start,
            // The held sample also anchors the next automation segment.
            curve: Curve::Constant(f64::from(value as f32)),
        }
    }

    fn value_at(&self, frame: f64) -> f64 {
        let elapsed = frame - self.start;
        match &self.curve {
            Curve::Constant(value) => *value,
            Curve::Ramp {
                from,
                to,
                end,
                exponential,
            } => {
                let fraction = elapsed / (end - self.start);
                if !exponential {
                    from + (to - from) * fraction
                } else if *from == 0.0 || from.is_sign_negative() != to.is_sign_negative() {
                    *from
                } else {
                    from * (to / from).powf(fraction)
                }
            }
            Curve::Target {
                from,
                to,
                time_constant,
            } => to + (from - to) * (-elapsed / time_constant).exp(),
            Curve::Values { values, duration } => {
                let last = values.len() - 1;
                let position = (elapsed / duration).clamp(0.0, 1.0) * last as f64;
                let index = position as usize;
                let from = f64::from(values[index]);
                let to = f64::from(values[(index + 1).min(last)]);
                from + (to - from) * (position - index as f64)
            }
        }
    }

    fn sample_at(&self, frame: f64) -> f64 {
        if let Curve::Ramp {
            from,
            to,
            end,
            exponential: false,
        } = self.curve
        {
            // Use the precision of PCM samples for the increment so an
            // equivalent ramp supplied through an input rounds the same way.
            let fraction = (frame - self.start) / (end - self.start);
            let increment = ((to - from) * fraction) as f32;
            if increment.is_finite() {
                return from + f64::from(increment);
            }
        }
        self.value_at(frame)
    }
}

fn sort_events(events: &mut [AutomationEvent]) {
    // Keep insertion order among events scheduled for the same time.
    events.sort_by(|a, b| a.time.partial_cmp(&b.time).expect("finite automation time"));
}

fn segments(value: f32, events: &[AutomationEvent], rate: f64) -> Vec<Segment> {
    let mut current = Segment::step(0.0, f64::from(value));
    let mut segments = Vec::with_capacity(events.len() + 1);
    for (index, event) in events.iter().enumerate() {
        let frame = event.time * rate;
        if frame > current.start {
            if let Some((initial_value, exponential)) = event.kind.ramp() {
                // A ramp without a predecessor starts with the value at
                // scheduling time. Each offline timeline begins at time zero.
                let from = if index == 0 {
                    initial_value
                } else {
                    current.value_at(current.start)
                };
                current.curve = Curve::Ramp {
                    from,
                    to: event.value,
                    end: frame,
                    exponential,
                };
            }
            segments.push(current.clone());
        }
        current = match &event.kind {
            AutomationKind::SetTarget { time_constant } if *time_constant > 0.0 => Segment {
                start: frame,
                curve: Curve::Target {
                    from: current.value_at(frame),
                    to: event.value,
                    time_constant: f64::from(*time_constant) * rate,
                },
            },
            AutomationKind::ValueCurve {
                values,
                duration,
                end_time,
            } => {
                let curve = Segment {
                    start: frame,
                    curve: Curve::Values {
                        values: Arc::clone(values),
                        duration: duration * rate,
                    },
                };
                let end = end_time * rate;
                let held = if *end_time == event.time + duration {
                    f64::from(*values.last().expect("Nonempty value curve"))
                } else {
                    curve.value_at(end)
                };
                segments.push(curve);
                // Subsequent events start from the final sample of the curve.
                Segment::step(end, held)
            }
            _ => Segment::step(frame, event.value),
        };
    }
    segments.push(current);
    segments
}

pub fn cancel_scheduled_values(events: &mut Vec<AutomationEvent>, time: f64) {
    events.retain(|event| {
        event.time < time
            && !matches!(event.kind, AutomationKind::ValueCurve { end_time, .. } if end_time >= time)
    });
}

pub fn cancel_and_hold(value: f32, events: &mut Vec<AutomationEvent>, time: f64) {
    sort_events(events);
    let keep = events.partition_point(|event| event.time <= time);
    let previous = keep.checked_sub(1).and_then(|index| events.get(index));
    if let Some(AutomationEvent {
        time: start,
        kind: AutomationKind::ValueCurve { end_time, .. },
        ..
    }) = previous
        && time < *end_time
    {
        if *start == time {
            events.truncate(keep - 1);
        } else {
            events.truncate(keep);
            if let AutomationKind::ValueCurve { end_time, .. } = &mut events[keep - 1].kind {
                // Stop the curve without changing the spacing of its samples.
                *end_time = time;
            }
        }
        return;
    }
    let kind = if let Some(next) = events.get(keep).filter(|event| event.kind.ramp().is_some()) {
        Some(next.kind.clone())
    } else if previous.is_some_and(|event| matches!(event.kind, AutomationKind::SetTarget { .. })) {
        Some(AutomationKind::SetValue)
    } else {
        None
    };
    let hold = kind.map(|kind| {
        // The first event after the hold can define the current ramp.
        // Later events only affect segments that will be discarded.
        let end = (keep + 1).min(events.len());
        let value = segments(value, &events[..end], 1.0)
            .into_iter()
            .rfind(|segment| segment.start <= time)
            .expect("AudioParam timeline starts at zero")
            .value_at(time);
        AutomationEvent { time, value, kind }
    });
    events.truncate(keep);
    events.extend(hold);
}

pub(super) struct ParamInput {
    pub(super) source: usize,
    pub(super) output: usize,
}

struct Modulation {
    start: usize,
    samples: Block,
}

pub struct Param {
    value: f32,
    current_value: f32,
    default_value: f32,
    frame: usize,
    segment: Segment,
    segments: std::iter::Peekable<std::vec::IntoIter<Segment>>,
    limits: RangeInclusive<f64>,
    k_rate: bool,
    pub(super) inputs: Vec<ParamInput>,
    modulation: Option<Box<Modulation>>,
}

impl Param {
    pub fn new(
        value: f32,
        default_value: f32,
        mut events: Vec<AutomationEvent>,
        rate: f64,
        limits: RangeInclusive<f64>,
        k_rate: bool,
    ) -> Self {
        let segments = if events.is_empty() {
            Vec::new()
        } else {
            sort_events(&mut events);
            segments(value, &events, rate)
        };
        Self {
            value,
            current_value: value,
            default_value,
            frame: 0,
            segment: Segment::step(0.0, f64::from(value)),
            segments: segments.into_iter().peekable(),
            limits,
            k_rate,
            inputs: Vec::new(),
            modulation: None,
        }
    }

    #[cfg(test)]
    pub(super) fn constant(value: f32, k_rate: bool) -> Self {
        Self::new(value, value, Vec::new(), 1.0, f64::MIN..=f64::MAX, k_rate)
    }

    pub fn connect(&mut self, source: usize, output: usize) {
        self.inputs.push(ParamInput { source, output });
    }

    pub(super) fn use_quantum_rate(&mut self) {
        self.k_rate = true;
    }

    pub(super) fn modulation_frames(&self, frames: usize, quantum_offset: usize) -> usize {
        if self.k_rate {
            usize::from(quantum_offset == 0)
        } else {
            frames
        }
    }

    pub(super) fn modulation_buffer(
        &mut self,
        start: usize,
        frames: usize,
    ) -> (&[ParamInput], &mut Block) {
        let modulation = self.modulation.get_or_insert_with(|| {
            Box::new(Modulation {
                start,
                samples: vec![0.0; frames],
            })
        });
        modulation.start = start;
        (&self.inputs, &mut modulation.samples)
    }

    fn advance_to(&mut self, frame: usize) -> f64 {
        self.frame = frame;
        let frame = frame as f64;
        while let Some(segment) = self.segments.next_if(|segment| segment.start <= frame) {
            self.segment = segment;
        }
        self.segment.sample_at(frame)
    }

    fn clamp(&self, value: f64) -> f32 {
        value.clamp(*self.limits.start(), *self.limits.end()) as f32
    }

    fn compute_at(&self, frame: usize, intrinsic: f64) -> f32 {
        let value = if let Some(modulation) = &self.modulation {
            intrinsic + f64::from(modulation.samples[frame - modulation.start])
        } else {
            intrinsic
        };
        self.clamp(if value.is_nan() {
            f64::from(self.default_value)
        } else {
            value
        })
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        let intrinsic = self.advance_to(frame);
        // AudioParam.value samples the intrinsic value at the start of the quantum.
        self.current_value = self.clamp(intrinsic);
        self.value = self.compute_at(frame, intrinsic);
    }

    pub(super) fn at(&mut self, frame: usize) -> f32 {
        if !self.k_rate {
            let intrinsic = self.advance_to(frame);
            self.value = self.compute_at(frame, intrinsic);
        }
        self.value
    }

    pub(super) fn next_change(&mut self) -> Option<usize> {
        if self.k_rate {
            return None;
        }
        if self.modulation.is_some() {
            return Some(self.frame.saturating_add(1));
        }
        match &self.segment.curve {
            Curve::Constant(_) => self.segments.peek().map(|next| next.start.ceil() as usize),
            _ => Some(self.frame.saturating_add(1)),
        }
    }

    pub(super) fn current_value(&self) -> f32 {
        self.current_value
    }

    pub(super) fn computed_value(&self) -> f32 {
        self.value
    }

    pub(super) fn max_value(&self) -> f32 {
        *self.limits.end() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unscheduled_parameters_clamp_without_pending_segments() {
        for k_rate in [false, true] {
            let mut parameter = Param::new(4.0, 4.0, Vec::new(), 48_000.0, -2.0..=2.0, k_rate);
            assert_eq!(parameter.segments.len(), 0);
            for frame in [0, 128, 256] {
                parameter.begin_quantum(frame);
                assert_eq!(parameter.at(frame + 64), 2.0);
                assert_eq!(parameter.current_value(), 2.0);
                assert_eq!(parameter.next_change(), None);
            }
        }
        let mut scheduled = Param::new(
            0.25,
            0.25,
            vec![AutomationEvent {
                time: 128.0,
                value: 0.75,
                kind: AutomationKind::SetValue,
            }],
            1.0,
            f64::MIN..=f64::MAX,
            false,
        );
        scheduled.begin_quantum(0);
        assert_eq!(scheduled.at(127), 0.25);
        assert_eq!(scheduled.next_change(), Some(128));
        scheduled.begin_quantum(128);
        assert_eq!(scheduled.current_value(), 0.75);
        assert_eq!(scheduled.next_change(), None);
    }

    fn ramp(from: f32, to: f32, k_rate: bool) -> Param {
        Param::new(
            from,
            from,
            vec![AutomationEvent {
                time: 2000.0,
                value: f64::from(to),
                kind: AutomationKind::LinearRamp {
                    initial_value: f64::from(from),
                },
            }],
            1.0,
            f64::MIN..=f64::MAX,
            k_rate,
        )
    }

    #[test]
    fn linear_ramps_match_pcm_increments_for_both_automation_rates() {
        for k_rate in [false, true] {
            let mut reference = ramp(1.0, 2.0, k_rate);
            let mut input = ramp(0.0, 1.0, false);
            for start in (0..2000).step_by(128) {
                reference.begin_quantum(start);
                for frame in start..(start + 128).min(2000) {
                    let sample = if k_rate { start } else { frame };
                    assert_eq!(reference.at(frame), 1.0 + input.at(sample), "frame {frame}");
                }
            }
        }
    }

    #[test]
    fn wide_linear_ramps_keep_finite_samples_when_the_increment_overflows_f32() {
        let mut param = ramp(-f32::MAX, f32::MAX, false);
        assert_eq!(param.at(1500), f32::MAX / 2.0);
        assert_eq!(param.at(2000), f32::MAX);
    }

    #[test]
    fn k_rate_linear_automation_matches_a_ramping_input() {
        let limits = -4.0..=4.0;
        let ramp = |value, end, k_rate| {
            Param::new(
                value,
                value,
                vec![AutomationEvent {
                    time: 2000.0,
                    value: end,
                    kind: AutomationKind::LinearRamp {
                        initial_value: f64::from(value),
                    },
                }],
                1.0,
                limits.clone(),
                k_rate,
            )
        };
        let mut reference = ramp(1.0, 2.0, true);
        let mut source = ramp(0.0, 1.0, false);
        let mut modulated = Param::new(1.0, 1.0, Vec::new(), 1.0, limits, true);
        for frame in (0..2000).step_by(128) {
            let (_, samples) = modulated.modulation_buffer(frame, 1);
            samples[0] = source.at(frame);
            modulated.begin_quantum(frame);
            reference.begin_quantum(frame);
            assert_eq!(modulated.at(frame), reference.at(frame), "frame {frame}");
        }
    }

    #[test]
    fn modulation_is_added_before_clamping_and_nan_uses_the_default() {
        let events = vec![AutomationEvent {
            time: 0.0,
            value: 4.0,
            kind: AutomationKind::SetValue,
        }];
        let mut param = Param::new(1.0, 0.25, events, 1.0, -2.0..=2.0, false);
        let (_, samples) = param.modulation_buffer(0, 2);
        samples[0] = -3.0;
        samples[1] = f32::NAN;
        param.begin_quantum(0);
        assert_eq!(param.at(0), 1.0);
        assert_eq!(param.at(1), 0.25);
    }

    #[test]
    fn cancelling_future_events_retains_an_earlier_scheduled_target() {
        let mut events = vec![
            AutomationEvent {
                time: 5.0,
                value: 7.0,
                kind: AutomationKind::SetValue,
            },
            AutomationEvent {
                time: 2.0,
                value: 3.0,
                kind: AutomationKind::SetTarget { time_constant: 1.0 },
            },
        ];
        cancel_scheduled_values(&mut events, 4.0);
        let mut param = Param::new(1.0, 1.0, events, 1.0, -16.0..=16.0, false);
        assert_eq!(param.at(2), 1.0);
        assert_eq!(param.at(5), (3.0 - 2.0 * (-3.0f64).exp()) as f32);
    }

    #[test]
    fn held_exponential_ramp_keeps_its_shape_and_anchors_the_next_ramp() {
        let mut events = vec![AutomationEvent {
            time: 4.0,
            value: 16.0,
            kind: AutomationKind::ExponentialRamp { initial_value: 1.0 },
        }];
        cancel_and_hold(1.0, &mut events, 2.0);
        events.push(AutomationEvent {
            time: 4.0,
            value: 12.0,
            kind: AutomationKind::LinearRamp { initial_value: 1.0 },
        });
        let mut param = Param::new(1.0, 1.0, events, 1.0, -16.0..=16.0, false);
        let values: Vec<_> = (0..5).map(|frame| param.at(frame)).collect();
        assert_eq!(values, [1.0, 2.0, 4.0, 8.0, 12.0]);
    }

    #[test]
    fn a_ramp_after_a_shortened_curve_starts_at_the_held_float_sample() {
        let mut events = vec![AutomationEvent {
            time: 0.0,
            value: 0.0,
            kind: AutomationKind::ValueCurve {
                values: Arc::from([0.0, 1.0]),
                duration: 3.0,
                end_time: 3.0,
            },
        }];
        cancel_and_hold(0.0, &mut events, 1.0);
        let held = f64::from(1.0_f32 / 3.0);
        events.push(AutomationEvent {
            time: 3.0,
            value: -held,
            kind: AutomationKind::LinearRamp { initial_value: 0.0 },
        });
        let mut param = Param::new(0.0, 0.0, events, 1.0, -1.0..=1.0, false);
        assert_eq!(param.at(1), held as f32);
        assert_eq!(param.at(2), 0.0);
        assert_eq!(param.at(3), -held as f32);
    }

    #[test]
    fn shortened_value_curve_retains_sample_spacing() {
        let mut events = vec![AutomationEvent {
            time: 1.0,
            value: 0.0,
            kind: AutomationKind::ValueCurve {
                values: Arc::from([1.0, 3.0, 7.0]),
                duration: 4.0,
                end_time: 5.0,
            },
        }];
        cancel_and_hold(0.0, &mut events, 4.0);
        let mut param = Param::new(0.0, 0.0, events, 1.0, -16.0..=16.0, false);
        let values: Vec<_> = (0..7).map(|frame| param.at(frame)).collect();
        assert_eq!(values, [0.0, 1.0, 2.0, 3.0, 5.0, 5.0, 5.0]);
    }
}

#[cfg(test)]
mod exponential_tests {
    use super::*;

    fn ramp(initial_value: f64, value: f64) -> AutomationEvent {
        AutomationEvent {
            time: 4.0,
            value,
            kind: AutomationKind::ExponentialRamp { initial_value },
        }
    }

    #[test]
    fn exponential_ramps_sample_geometrically_unless_zero_or_crossing_signs() {
        for (start, end, samples) in [
            (1., 16., [1., 2., 4., 8., 16.]),
            (-1., -16., [-1., -2., -4., -8., -16.]),
            (0., 4., [0., 0., 0., 0., 4.]),
            (-1., 4., [-1., -1., -1., -1., 4.]),
        ] {
            let mut parameter =
                Param::new(0., 0., vec![ramp(start, end)], 1., -100.0..=100.0, false);
            assert_eq!(std::array::from_fn(|i| parameter.at(i)), samples);
        }
    }

    #[test]
    fn holding_an_exponential_ramp_keeps_the_original_prefix() {
        let mut events = vec![
            AutomationEvent {
                time: 0.,
                value: 1.,
                kind: AutomationKind::SetValue,
            },
            ramp(3., 16.),
        ];
        cancel_and_hold(3., &mut events, 2.);
        let mut parameter = Param::new(3., 3., events, 1., -100.0..=100.0, false);
        assert_eq!(
            std::array::from_fn(|i| parameter.at(i)),
            [1., 2., 4., 4., 4.]
        );
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;

    #[test]
    fn holding_a_linear_ramp_keeps_every_sample_before_the_cancel_time() {
        let mut events = vec![AutomationEvent {
            time: 6.0,
            value: 1.0,
            kind: AutomationKind::LinearRamp { initial_value: 0.0 },
        }];
        cancel_and_hold(0.0, &mut events, 5.0);
        let mut param = Param::new(0.0, 0.0, events, 1.0, -1.0..=1.0, false);
        for frame in 0..=7 {
            assert_eq!(param.at(frame), frame.min(5) as f32 / 6.0, "frame {frame}");
        }
    }

    fn target(time: f64, value: f64, time_constant: f32) -> AutomationEvent {
        AutomationEvent {
            time,
            value,
            kind: AutomationKind::SetTarget { time_constant },
        }
    }

    #[test]
    fn targets_start_at_the_preceding_value_and_zero_is_a_step() {
        let mut param = Param::new(
            0.0,
            0.0,
            vec![
                target(0.0, 1.0, 0.5),
                target(0.5, 0.0, 0.25),
                target(1.0, 0.75, 0.0),
            ],
            128.0,
            f64::MIN..=f64::MAX,
            false,
        );
        let one = (-1.0_f32).exp();
        assert_eq!(param.at(0), 0.0);
        assert!((param.at(64) - (1.0 - one)).abs() < 1e-6);
        assert!((param.at(96) - (1.0 - one) * one).abs() < 1e-6);
        assert_eq!(param.at(128), 0.75);
    }

    #[test]
    fn holding_an_early_ramp_uses_its_endpoint_and_discards_the_remaining_schedule() {
        let mut events = (5..1024)
            .rev()
            .map(|frame| AutomationEvent {
                time: f64::from(frame),
                value: 12.0,
                kind: AutomationKind::SetValue,
            })
            .collect::<Vec<_>>();
        events.push(AutomationEvent {
            time: 4.0,
            value: 10.0,
            kind: AutomationKind::LinearRamp { initial_value: 2.0 },
        });
        cancel_and_hold(2.0, &mut events, 2.0);
        assert_eq!(events.len(), 1);
        let mut param = Param::new(2.0, 2.0, events, 1.0, -16.0..=16.0, false);
        assert_eq!(
            [param.at(0), param.at(1), param.at(2), param.at(1024)],
            [2., 4., 6., 6.]
        );

        let mut events = vec![target(0., 0., 1.)];
        cancel_and_hold(1., &mut events, 2.);
        let mut param = Param::new(1., 1., events, 1., -16.0..=16.0, false);
        assert_eq!(param.at(2), (-2.0f64).exp() as f32);
        assert_eq!(param.at(1024), param.at(2048));
    }

    #[test]
    fn holding_an_automated_ramp_preserves_equal_time_insertion_order() {
        for first in [0.0, -0.0] {
            let mut events = vec![
                AutomationEvent {
                    time: first,
                    value: 2.0,
                    kind: AutomationKind::SetValue,
                },
                AutomationEvent {
                    time: -first,
                    value: 4.0,
                    kind: AutomationKind::SetValue,
                },
                AutomationEvent {
                    time: 4.0,
                    value: 8.0,
                    kind: AutomationKind::LinearRamp { initial_value: 0.0 },
                },
            ];
            cancel_and_hold(0.0, &mut events, 2.0);
            let mut param = Param::new(0.0, 0.0, events, 1.0, -16.0..=16.0, false);
            let samples: Vec<_> = (0..5).map(|frame| param.at(frame)).collect();
            assert_eq!(samples, [4.0, 5.0, 6.0, 6.0, 6.0]);
        }
    }

    #[test]
    fn cancel_and_hold_keeps_the_prefix_of_a_target() {
        let mut events = vec![target(0.0, 0.0, 1.0), target(3.0, 7.0, 1.0)];
        cancel_and_hold(1.0, &mut events, 1.5);
        let mut param = Param::new(1.0, 1.0, events, 8.0, f64::MIN..=f64::MAX, false);
        for frame in 0..32 {
            let time = (frame.min(12) as f32) / 8.0;
            assert!((param.at(frame) - (-time).exp()).abs() < 1e-6);
        }
    }
}
