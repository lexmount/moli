use super::render::{Block, speaker_mix_routes};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct History<const TAPS: usize> {
    pub(super) input: [f64; TAPS],
    pub(super) output: [f64; TAPS],
}

impl<const TAPS: usize> Default for History<TAPS> {
    fn default() -> Self {
        Self {
            input: [0.0; TAPS],
            output: [0.0; TAPS],
        }
    }
}

impl<const TAPS: usize> History<TAPS> {
    fn add(&mut self, other: Self, gain: f64) {
        for i in 0..TAPS {
            self.input[i] += other.input[i] * gain;
            self.output[i] += other.output[i] * gain;
        }
    }

    fn is_silent(&self, input_floor: f64, output_floor: f64) -> bool {
        let silent = |value: &f64, floor| *value == 0.0 || value.abs() < floor;
        self.input.iter().all(|value| silent(value, input_floor))
            && self.output.iter().all(|value| silent(value, output_floor))
    }
}

pub(super) struct FilterChannels<const TAPS: usize> {
    current: Vec<History<TAPS>>,
    tail: Vec<History<TAPS>>,
    input_samples: Vec<f64>,
    input_floor: f64,
    output_floor: f64,
}

impl<const TAPS: usize> FilterChannels<TAPS> {
    pub(super) fn new(input_floor: f64, output_floor: f64) -> Self {
        Self {
            current: Vec::new(),
            tail: Vec::new(),
            input_samples: Vec::new(),
            input_floor,
            output_floor,
        }
    }

    pub(super) fn width(&self) -> usize {
        self.current.len().max(self.tail.len())
    }

    pub(super) fn retained_samples(&self) -> usize {
        self.storage_samples(0)
    }

    pub(super) fn storage_samples(&self, channels: usize) -> usize {
        // Include running history, decaying history, and samples awaiting
        // speaker mixing while the channel count decreases.
        let current = self.current.capacity().max(channels);
        let tail = self.tail.capacity().max(channels);
        let scratch = self.input_samples.capacity().max(channels);
        ((current + tail) * size_of::<History<TAPS>>() + scratch * size_of::<f64>())
            / size_of::<f32>()
    }

    fn silent(&self, histories: &[History<TAPS>]) -> bool {
        histories
            .iter()
            .all(|history| history.is_silent(self.input_floor, self.output_floor))
    }

    pub(super) fn has_tail(&self) -> bool {
        !self.silent(&self.current) || !self.silent(&self.tail)
    }

    pub(super) fn set_input_channels(&mut self, channels: usize, speakers: bool) -> usize {
        if self.silent(&self.tail) {
            self.tail.clear();
        }
        if channels < self.current.len() {
            // Older, wider input keeps contributing to the original output
            // channels as it decays. Start filtering the narrower input with
            // its own history so its width can take effect once the tail ends.
            if !self.silent(&self.current) {
                let width = self.width();
                self.tail.reserve_exact(width - self.tail.len());
                self.tail.resize(width, History::default());
                mix_histories(&self.current, &mut self.tail, speakers);
            }
            self.current.clear();
        }
        self.current
            .reserve_exact(channels.saturating_sub(self.current.len()));
        self.current.resize(channels, History::default());
        if !self.tail.is_empty() && channels >= self.tail.len() {
            mix_histories(&self.tail, &mut self.current, speakers);
            self.tail.clear();
        }
        self.width().max(1)
    }

    pub(super) fn render(
        &mut self,
        range: Range<usize>,
        speakers: bool,
        output: &mut [Block],
        can_skip_silence: impl Fn(&History<TAPS>) -> bool,
        mut tick: impl FnMut(&mut History<TAPS>, f64) -> f64,
    ) {
        if self.tail.is_empty() {
            for (state, channel) in self.current.iter_mut().zip(output) {
                let samples = &mut channel[range.clone()];
                if can_skip_silence(state) && samples.iter().all(|&x| x == 0.0) {
                    continue;
                }
                for sample in samples {
                    *sample = tick(state, f64::from(*sample)) as f32;
                }
            }
            return;
        }

        self.input_samples
            .reserve_exact(self.current.len().saturating_sub(self.input_samples.len()));
        self.input_samples.resize(self.current.len(), 0.0);
        let routes = speaker_mix_routes(speakers, self.input_samples.len(), output.len());
        for offset in range {
            for ((sample, state), input) in self
                .input_samples
                .iter_mut()
                .zip(&mut self.current)
                .zip(&*output)
            {
                *sample = tick(state, f64::from(input[offset]));
            }
            for (state, channel) in self.tail.iter_mut().zip(&mut *output) {
                channel[offset] = tick(state, 0.0) as f32;
            }
            if let Some(routes) = routes {
                for &(source, target, gain) in routes {
                    output[target][offset] += (self.input_samples[source] * f64::from(gain)) as f32;
                }
            } else {
                for (channel, sample) in output.iter_mut().zip(&self.input_samples) {
                    channel[offset] += *sample as f32;
                }
            }
        }
    }
}

fn mix_histories<const TAPS: usize>(
    source: &[History<TAPS>],
    target: &mut [History<TAPS>],
    speakers: bool,
) {
    if let Some(routes) = speaker_mix_routes(speakers, source.len(), target.len()) {
        for &(from, to, gain) in routes {
            target[to].add(source[from], f64::from(gain));
        }
    } else {
        for (&source, target) in source.iter().zip(target) {
            target.add(source, 1.0);
        }
    }
}
