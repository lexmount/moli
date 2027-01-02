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
    pub sample_rate: f64,
    pub context_rate: f64,
    pub offset: f64,
    pub duration: f64,
    pub loop_points: Option<(f64, f64)>,
}

pub struct BufferSource {
    samples: Arc<[Vec<f32>]>,
    length: f64,
    parameters: [Param; 2],
    rate_ratio: f64,
    schedule: BufferSourceSchedule,
    loop_points: Option<(f64, f64)>,
    entered_loop: bool,
    position: f64,
    remaining: f64,
    step: f64,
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
        // No acquired channels means the source has no buffer. There is no
        // natural end to report for that silence, but stop() still applies.
        let finished_at = ((!samples.is_empty() && length == 0.0)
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
            entered_loop: false,
            position: to_frames(options.offset).min(length),
            remaining,
            step: 0.0,
            finished_at,
        }
    }

    pub(super) fn channel_count(&self) -> usize {
        self.samples.len().max(1)
    }

    pub(super) fn sample_count(&self) -> usize {
        self.samples.len() * self.length as usize
    }

    pub(super) fn generates_signal(&self) -> bool {
        !self.samples.is_empty() && self.finished_at.is_none()
    }

    pub(super) fn parameter_values(&self) -> [f32; 2] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn ended_at(&self, frames: usize) -> Option<usize> {
        let end = self.finished_at.unwrap_or(self.schedule.stop);
        (end <= frames).then_some(end)
    }

    /// Returns the number of channels that need interpolation this quantum.
    pub(super) fn begin_quantum(&mut self, start: usize, end: usize) -> usize {
        for param in &mut self.parameters {
            param.begin_quantum(start);
        }
        if !self.generates_signal() || self.schedule.first >= end || self.schedule.stop <= start {
            return 0;
        }
        let [rate, detune] = self.parameter_values().map(f64::from);
        self.step = if rate == 0.0 {
            0.0
        } else {
            (rate * (detune / 1200.0).exp2() * self.rate_ratio).clamp(-f64::MAX, f64::MAX)
        };
        if start <= self.schedule.first {
            if let Some((loop_start, loop_end)) = self.loop_points {
                if self.step >= 0.0 && self.position >= loop_end {
                    self.position = loop_start;
                } else if self.step < 0.0 {
                    self.position = self.position.max(loop_start);
                }
            }
            // Advance from the requested start time to the first output sample.
            self.advance(self.schedule.start_delay * self.step);
        }
        if !self.can_play() {
            self.finished_at = Some(start.max(self.schedule.first));
            return 0;
        }
        self.channel_count()
    }

    pub(super) fn render<const BLOCK: usize>(
        &mut self,
        start: usize,
        length: usize,
        output: &mut [[f32; BLOCK]],
    ) {
        if !self.generates_signal() {
            return;
        }
        for frame in start.max(self.schedule.first)..(start + length).min(self.schedule.stop) {
            if self.position < self.length {
                let index = self.position as usize;
                let fraction = self.position - index as f64;
                let next = if fraction == 0.0 {
                    self.position
                } else {
                    self.wrap_loop((index + 1) as f64)
                };
                for (channel, samples) in output.iter_mut().zip(self.samples.iter()) {
                    let value = samples[index];
                    channel[frame - start] = if fraction == 0.0 {
                        value
                    } else {
                        interpolate(f64::from(value), sample_at(samples, next), fraction) as f32
                    };
                }
            }
            self.advance(self.step);
            if !self.can_play() {
                self.finished_at = Some(frame + 1);
                break;
            }
        }
    }

    fn can_play(&self) -> bool {
        self.remaining > 0.0
            && self.position >= 0.0
            && (self.position < self.length || (self.position == self.length && self.step < 0.0))
    }

    fn advance(&mut self, movement: f64) {
        let previous = self.position;
        self.position += movement;
        self.remaining -= movement.abs();
        if let Some((start, end)) = self.loop_points {
            // Enter from the prefix when playing forward or the suffix when
            // playing backward. A step may cross the whole loop at once.
            self.entered_loop |= (previous < end && self.position >= start)
                || (previous >= start && self.position < end);
            self.position = self.wrap_loop(self.position);
        }
    }

    fn wrap_loop(&self, position: f64) -> f64 {
        if self.entered_loop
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
    fn buffer_interpolation_counts_only_playing_channels() {
        let rate = 8192.0;
        let quantum = 128;
        for channels in [1, 2] {
            let mut source = BufferSource::new(
                vec![vec![1.0; quantum]; channels],
                [Param::new(1.0, vec![], true), Param::new(0.0, vec![], true)],
                BufferSourceOptions {
                    schedule: BufferSourceSchedule::new(quantum as f64 / rate, f64::INFINITY, rate),
                    sample_rate: rate,
                    context_rate: rate,
                    offset: 0.0,
                    duration: f64::INFINITY,
                    loop_points: None,
                },
            );
            let mut output = [[0.0; 128]; 2];
            assert_eq!(source.begin_quantum(0, quantum), 0);
            assert_eq!(source.begin_quantum(quantum, 2 * quantum), channels);
            source.render(quantum, quantum, &mut output);
            assert!(
                output[..channels]
                    .iter()
                    .flatten()
                    .all(|&sample| sample == 1.0)
            );
            assert_eq!(source.begin_quantum(2 * quantum, 3 * quantum), 0);
        }
    }

    #[test]
    fn shared_buffer_source_channels_do_not_share_playback_cursors() {
        let samples: Arc<[Vec<f32>]> = Arc::from([vec![1.0, 2.0, 3.0, 4.0]]);
        let source = |offset| {
            BufferSource::new(
                Arc::clone(&samples),
                [Param::new(1.0, vec![], true), Param::new(0.0, vec![], true)],
                BufferSourceOptions {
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
        let mut source = BufferSource::new(
            vec![(0..10).map(|i| i as f32).collect()],
            [
                Param::new(1.0, vec![(2, 2.0)], true),
                Param::new(0.0, vec![(4, -1200.0)], true),
            ],
            BufferSourceOptions {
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
                [
                    Param::new(1.0, Vec::new(), true),
                    Param::new(0.0, Vec::new(), true),
                ],
                BufferSourceOptions {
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
