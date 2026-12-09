use super::Param;
use std::sync::Arc;

pub struct BufferSourceSchedule {
    first: usize,
    stop: usize,
    start_delay: f64,
}

impl BufferSourceSchedule {
    pub fn new(start: f64, stop: f64, context_rate: f64) -> Self {
        let start = sample_position(start, context_rate);
        let first = start.ceil() as usize;
        Self {
            first,
            stop: sample_position(stop, context_rate).ceil() as usize,
            start_delay: first as f64 - start,
        }
    }

    pub fn overlaps(&self, frames: usize) -> bool {
        self.first < self.stop.min(frames)
    }
}

pub struct BufferSourceOptions {
    pub schedule: BufferSourceSchedule,
    pub has_buffer: bool,
    pub sample_rate: f64,
    pub context_rate: f64,
    pub offset: f64,
    pub duration: f64,
    pub loop_points: Option<(f64, f64)>,
}

pub struct BufferSource {
    samples: Arc<[Vec<f32>]>,
    length: f64,
    pub(super) parameters: [Param; 2],
    rate_ratio: f64,
    schedule: BufferSourceSchedule,
    loop_points: Option<(f64, f64)>,
    state: BufferSourceState,
    step: f64,
}

#[derive(Clone, Copy)]
pub(super) struct BufferSourceState {
    entered_loop: bool,
    position: f64,
    remaining: f64,
    finished_at: Option<usize>,
}

impl BufferSource {
    #[cfg(feature = "audio-ext")]
    pub(super) fn set_stop(&mut self, when: f64, rate: f64) {
        self.schedule.stop = sample_position(when, rate).ceil() as usize;
    }

    pub fn new(
        samples: impl Into<Arc<[Vec<f32>]>>,
        parameters: [Param; 2],
        options: BufferSourceOptions,
    ) -> Self {
        let samples = samples.into();
        let length = samples.first().map_or(0, Vec::len) as f64;
        let to_frames = |time| sample_position(time, options.sample_rate);
        let loop_points = options.loop_points.map(|(start, end)| {
            let start = to_frames(start).max(0.0);
            let end = to_frames(end).min(length);
            if start < end {
                (start, end)
            } else {
                (0.0, length)
            }
        });
        let remaining = to_frames(options.duration);
        let schedule = options.schedule;
        let finished_at = ((length == 0.0 && options.has_buffer)
            || remaining == 0.0
            || schedule.stop <= schedule.first)
            .then_some(schedule.first.min(schedule.stop));
        Self {
            samples,
            length,
            parameters,
            rate_ratio: options.sample_rate / options.context_rate,
            schedule,
            loop_points,
            state: BufferSourceState {
                entered_loop: false,
                position: to_frames(options.offset).min(length),
                remaining,
                finished_at,
            },
            step: 0.0,
        }
    }

    pub(super) fn save_state(&self, end: usize) -> Option<BufferSourceState> {
        (self.schedule.first < end || self.state.finished_at.is_some_and(|frame| frame < end)).then(
            || BufferSourceState {
                finished_at: self.ended_at(end),
                ..self.state
            },
        )
    }

    pub(super) fn restore_state(&mut self, state: BufferSourceState) {
        self.state = BufferSourceState {
            finished_at: state.finished_at.or(self.state.finished_at),
            ..state
        };
    }

    pub(super) fn channel_count(&self) -> usize {
        self.samples.len().max(1)
    }

    pub(super) fn sample_count(&self) -> usize {
        self.samples.len() * self.length as usize
    }

    pub(super) fn generates_signal(&self) -> bool {
        // Without an acquired buffer there is no natural end. The schedule
        // still supplies a stop time, and a later segment can acquire samples.
        !self.samples.is_empty() && self.state.finished_at.is_none()
    }

    pub(super) fn parameter_values(&self) -> [f32; 2] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn ended_at(&self, frames: usize) -> Option<usize> {
        let end = self.state.finished_at.unwrap_or(self.schedule.stop);
        (end <= frames).then_some(end)
    }

    pub(super) fn begin_quantum(&mut self, start: usize, end: usize) -> bool {
        let generates_signal = self.generates_signal();
        let [playback_rate, detune] = &mut self.parameters;
        playback_rate.begin_quantum(start);
        detune.begin_quantum(start);
        if !generates_signal || self.schedule.first >= end || self.schedule.stop <= start {
            return false;
        }
        let rate = f64::from(playback_rate.computed_value());
        self.step = if rate == 0.0 {
            0.0
        } else {
            (rate * (f64::from(detune.computed_value()) / 1200.0).exp2() * self.rate_ratio)
                .clamp(-f64::MAX, f64::MAX)
        };
        if start <= self.schedule.first {
            if let Some((loop_start, loop_end)) = self.loop_points {
                if self.step >= 0.0 && self.state.position >= loop_end {
                    self.state.position = loop_start;
                } else if self.step < 0.0 {
                    self.state.position = self.state.position.max(loop_start);
                }
            }
            // Advance from the requested start time to the first output sample.
            self.advance(self.schedule.start_delay * self.step);
        }
        if !self.can_play() {
            self.state.finished_at = Some(start.max(self.schedule.first));
            return false;
        }
        true
    }

    pub(super) fn render(&mut self, start: usize, length: usize, output: &mut [impl AsMut<[f32]>]) {
        if !self.generates_signal() {
            return;
        }
        for frame in start.max(self.schedule.first)..(start + length).min(self.schedule.stop) {
            if self.state.position < self.length {
                let index = self.state.position as usize;
                let fraction = self.state.position - index as f64;
                let next = if fraction == 0.0 {
                    self.state.position
                } else {
                    self.wrap_loop((index + 1) as f64)
                };
                for (channel, samples) in output.iter_mut().zip(self.samples.iter()) {
                    let value = samples[index];
                    channel.as_mut()[frame - start] = if fraction == 0.0 {
                        value
                    } else {
                        interpolate(f64::from(value), sample_at(samples, next), fraction) as f32
                    };
                }
            }
            self.advance(self.step);
            if !self.can_play() {
                self.state.finished_at = Some(frame + 1);
                break;
            }
        }
    }

    fn can_play(&self) -> bool {
        self.state.remaining > 0.0
            && self.state.position >= 0.0
            && (self.state.position < self.length
                || (self.state.position == self.length && self.step < 0.0))
    }

    fn advance(&mut self, movement: f64) {
        let previous = self.state.position;
        self.state.position += movement;
        self.state.remaining -= movement.abs();
        if let Some((start, end)) = self.loop_points {
            // Enter from the prefix when playing forward or the suffix when
            // playing backward. A step may cross the whole loop at once.
            self.state.entered_loop |= (previous < end && self.state.position >= start)
                || (previous >= start && self.state.position < end);
            self.state.position = self.wrap_loop(self.state.position);
        }
    }

    fn wrap_loop(&self, position: f64) -> f64 {
        if self.state.entered_loop
            && let Some((start, end)) = self.loop_points
            && (position < start || position >= end)
        {
            let wrapped = start + (position - start).rem_euclid(end - start);
            return if wrapped < end { wrapped } else { start };
        }
        position
    }
}

fn sample_position(time: f64, rate: f64) -> f64 {
    let position = time * rate;
    let nearest = position.round();
    // A round trip through seconds can put a whole frame just above or below
    // its integer position. Preserve author-specified fractional frames.
    if (position - nearest).abs() <= position.abs() * f64::EPSILON {
        nearest
    } else {
        position
    }
}

fn sample_at(samples: &[f32], position: f64) -> f64 {
    let last = samples.len() - 1;
    let index = (position as usize).min(last);
    let value = f64::from(samples[index]);
    let fraction = position - index as f64;
    if fraction == 0.0 || last == 0 {
        value
    } else if index == last {
        // Continue the slope of the last two samples through the final interval.
        value + (value - f64::from(samples[last - 1])) * fraction
    } else {
        interpolate(value, f64::from(samples[index + 1]), fraction)
    }
}

fn interpolate(a: f64, b: f64, fraction: f64) -> f64 {
    a * (1.0 - fraction) + b * fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_buffer_source_channels_do_not_share_playback_cursors() {
        let samples: Arc<[Vec<f32>]> = Arc::from([vec![1.0, 2.0, 3.0, 4.0]]);
        let source = |offset| {
            BufferSource::new(
                Arc::clone(&samples),
                [Param::constant(1.0, true), Param::constant(0.0, true)],
                BufferSourceOptions {
                    has_buffer: true,
                    schedule: BufferSourceSchedule::new(0.0, f64::INFINITY, 8000.0),
                    sample_rate: 8000.0,
                    context_rate: 8000.0,
                    offset,
                    duration: f64::INFINITY,
                    loop_points: None,
                },
            )
        };
        let mut a = source(0.0);
        let mut b = source(2.0 / 8000.0);
        assert!(Arc::ptr_eq(&a.samples, &b.samples));
        let mut data = [[0.0; 2]];
        b.begin_quantum(0, 2);
        b.render(0, 2, &mut data);
        assert_eq!(data[0], [3.0, 4.0]);
        a.begin_quantum(0, 2);
        a.render(0, 2, &mut data);
        assert_eq!(data[0], [1.0, 2.0]);
        assert_eq!(samples[0], [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn buffer_source_samples_rate_and_detune_once_per_quantum() {
        use crate::dsp::{AutomationEvent, AutomationKind};

        let step = |initial, frame: u32, value| {
            let event = AutomationEvent {
                time: f64::from(frame) / 8000.0,
                value,
                kind: AutomationKind::SetValue,
            };
            Param::new(
                initial,
                initial,
                vec![event],
                8000.0,
                f64::MIN..=f64::MAX,
                true,
            )
        };
        let mut source = BufferSource::new(
            vec![(0..10).map(|i| i as f32).collect()],
            [step(1.0, 2, 2.0), step(0.0, 4, -1200.0)],
            BufferSourceOptions {
                has_buffer: true,
                schedule: BufferSourceSchedule::new(0.0, f64::INFINITY, 8000.0),
                sample_rate: 8000.0,
                context_rate: 8000.0,
                offset: 0.0,
                duration: f64::INFINITY,
                loop_points: None,
            },
        );
        for (start, expected, values) in [
            (0, [0.0, 1.0], [1.0, 0.0]),
            (2, [2.0, 4.0], [2.0, 0.0]),
            (4, [6.0, 7.0], [2.0, -1200.0]),
        ] {
            let mut output = [[0.0; 2]];
            source.begin_quantum(start, start + 2);
            source.render(start, 2, &mut output);
            assert_eq!(source.parameter_values(), values);
            assert_eq!(output[0], expected);
        }
    }

    #[test]
    fn buffer_source_resamples_the_last_interval() {
        let render = |samples, loop_points| {
            let mut source = BufferSource::new(
                vec![samples],
                [Param::constant(1.0, true), Param::constant(0.0, true)],
                BufferSourceOptions {
                    has_buffer: true,
                    schedule: BufferSourceSchedule::new(0.0, f64::INFINITY, 8000.0),
                    sample_rate: 4000.0,
                    context_rate: 8000.0,
                    offset: 0.0,
                    duration: f64::INFINITY,
                    loop_points,
                },
            );
            let mut output = [[0.0; 6]];
            source.begin_quantum(0, 6);
            source.render(0, 6, &mut output);
            output[0]
        };

        assert_eq!(
            render(vec![0.25, 0.5], None),
            [0.25, 0.375, 0.5, 0.625, 0.0, 0.0]
        );
        assert_eq!(
            render(vec![0.25, 0.5], Some((0.0, 2.0 / 4000.0))),
            [0.25, 0.375, 0.5, 0.375, 0.25, 0.375]
        );
        assert_eq!(render(vec![0.75], None), [0.75, 0.75, 0.0, 0.0, 0.0, 0.0]);
    }
}
