use std::ops::RangeInclusive;

pub struct AutomationEvent {
    pub time: f64,
    pub value: f32,
    pub kind: AutomationKind,
}

#[derive(Clone, Copy)]
pub enum AutomationKind {
    SetValue,
    LinearRamp { initial_value: f64 },
}

#[derive(Clone, Copy)]
enum Curve {
    Constant(f64),
    Linear { from: f64, to: f64, end: f64 },
}

#[derive(Clone, Copy)]
struct Segment {
    start: f64,
    curve: Curve,
}

impl Segment {
    fn value_at(self, frame: f64) -> f64 {
        let elapsed = frame - self.start;
        match self.curve {
            Curve::Constant(value) => value,
            Curve::Linear { from, to, end } => from + (to - from) * (elapsed / (end - self.start)),
        }
    }
}

fn automation_segments(value: f32, events: &[AutomationEvent], rate: f64) -> Vec<Segment> {
    let initial_segment = Segment {
        start: 0.0,
        curve: Curve::Constant(f64::from(value)),
    };
    let mut current = initial_segment;
    let mut segments = Vec::with_capacity(events.len() + 1);
    for (index, event) in events.iter().enumerate() {
        let frame = event.time * rate;
        let value = f64::from(event.value);
        if frame > current.start {
            if let AutomationKind::LinearRamp { initial_value } = event.kind {
                // A ramp without a predecessor starts with the value at
                // scheduling time. Each offline timeline begins at time zero.
                let from = if index == 0 {
                    initial_value
                } else {
                    current.value_at(current.start)
                };
                current.curve = Curve::Linear {
                    from,
                    to: value,
                    end: frame,
                };
            }
            segments.push(current);
        }
        current = Segment {
            start: frame,
            curve: Curve::Constant(value),
        };
    }
    segments.push(current);
    segments
}

pub fn cancel_and_hold(value: f32, events: &mut Vec<AutomationEvent>, time: f64) {
    events.sort_by(|first, second| first.time.total_cmp(&second.time));
    let keep = events.partition_point(|event| event.time <= time);
    let hold = events.get(keep).and_then(|next| match next.kind {
        AutomationKind::SetValue => None,
        kind @ AutomationKind::LinearRamp { .. } => {
            let original = automation_segments(value, events, 1.0);
            let held_value = original
                .iter()
                .rfind(|segment| segment.start <= time)
                .expect("AudioParam timeline starts at zero")
                .value_at(time);
            Some(AutomationEvent {
                time,
                value: held_value as f32,
                kind,
            })
        }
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
    pub fn new(value: f32, events: Vec<(usize, f32)>, k_rate: bool) -> Self {
        let events = events
            .into_iter()
            .map(|(frame, value)| AutomationEvent {
                time: frame as f64,
                value,
                kind: AutomationKind::SetValue,
            })
            .collect();
        Self::with_automation(value, events, 1.0, f64::MIN..=f64::MAX, k_rate)
    }

    pub fn with_automation(
        value: f32,
        mut events: Vec<AutomationEvent>,
        rate: f64,
        limits: RangeInclusive<f64>,
        k_rate: bool,
    ) -> Self {
        // Keep the insertion order of events scheduled for the same time.
        events.sort_by(|a, b| a.time.partial_cmp(&b.time).expect("finite automation time"));
        let segments = automation_segments(value, &events, rate);
        Self {
            value,
            current_value: value,
            frame: 0,
            segment: Segment {
                start: 0.0,
                curve: Curve::Constant(f64::from(value)),
            },
            segments: segments.into_iter().peekable(),
            limits,
            k_rate,
        }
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
        match self.segment.curve {
            Curve::Constant(_) => self.segments.peek().map(|next| next.start.ceil() as usize),
            _ => Some(self.frame.saturating_add(1)),
        }
    }

    pub(super) fn max_value(&self) -> f64 {
        *self.limits.end()
    }

    pub(super) fn current_value(&self) -> f32 {
        self.current_value
    }
}
