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
        let original = segments(value, events, 1.0);
        let value = original
            .iter()
            .rfind(|segment| segment.start <= time)
            .expect("AudioParam timeline starts at zero")
            .value_at(time);
        AutomationEvent { time, value, kind }
    });
    events.truncate(keep);
    events.extend(hold);
}

pub struct Param {
    value: f32,
    current_value: f32,
    frame: usize,
    segment: Segment,
    segments: std::iter::Peekable<std::vec::IntoIter<Segment>>,
    limits: RangeInclusive<f64>,
    k_rate: bool,
}

impl Param {
    pub fn new(
        value: f32,
        mut events: Vec<AutomationEvent>,
        rate: f64,
        limits: RangeInclusive<f64>,
        k_rate: bool,
    ) -> Self {
        sort_events(&mut events);
        let segments = segments(value, &events, rate);
        Self {
            value,
            current_value: value,
            frame: 0,
            segment: Segment::step(0.0, f64::from(value)),
            segments: segments.into_iter().peekable(),
            limits,
            k_rate,
        }
    }

    #[cfg(test)]
    pub(super) fn constant(value: f32, k_rate: bool) -> Self {
        Self::new(value, Vec::new(), 1.0, f64::MIN..=f64::MAX, k_rate)
    }

    fn advance_to(&mut self, frame: usize) {
        self.frame = frame;
        let frame = frame as f64;
        while let Some(segment) = self.segments.next_if(|segment| segment.start <= frame) {
            self.segment = segment;
        }
        self.value = self
            .segment
            .value_at(frame)
            .clamp(*self.limits.start(), *self.limits.end()) as f32;
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        self.advance_to(frame);
        // AudioParam.value samples the intrinsic value at the start of the quantum.
        self.current_value = self.value;
    }

    pub(super) fn at(&mut self, frame: usize) -> f32 {
        if !self.k_rate {
            self.advance_to(frame);
        }
        self.value
    }

    pub(super) fn next_change(&mut self) -> Option<usize> {
        if self.k_rate {
            return None;
        }
        match &self.segment.curve {
            Curve::Constant(_) => self.segments.peek().map(|next| next.start.ceil() as usize),
            _ => Some(self.frame.saturating_add(1)),
        }
    }

    pub(super) fn current_value(&self) -> f32 {
        self.current_value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut param = Param::new(1.0, events, 1.0, -16.0..=16.0, false);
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
        let mut param = Param::new(1.0, events, 1.0, -16.0..=16.0, false);
        let values: Vec<_> = (0..5).map(|frame| param.at(frame)).collect();
        assert_eq!(values, [1.0, 2.0, 4.0, 8.0, 12.0]);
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
        let mut param = Param::new(0.0, events, 1.0, -16.0..=16.0, false);
        let values: Vec<_> = (0..7).map(|frame| param.at(frame)).collect();
        assert_eq!(values, [0.0, 1.0, 2.0, 3.0, 5.0, 5.0, 5.0]);
    }
}
