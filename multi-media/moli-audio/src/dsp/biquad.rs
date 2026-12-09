use super::{Param, render::Block, render::speaker_mix_routes};
use std::f64::consts::PI;
use std::mem::size_of;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum BiquadFilterType {
    #[default]
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

pub struct BiquadFrequencyResponse {
    nyquist: f64,
    transfer: Transfer,
}

enum Transfer {
    Constant(f64),
    Filter {
        numerator: Polynomial,
        denominator: Polynomial,
    },
}

#[derive(Clone, Copy)]
struct Polynomial {
    dc: f64,
    nyquist: f64,
    sine: f64,
}

impl Polynomial {
    fn coefficients(self) -> [f64; 3] {
        // The even and odd parts encode b0 + b2 and b0 - b2.
        let even = (self.dc + self.nyquist) / 4.0;
        let odd = self.sine / 2.0;
        [even + odd, (self.dc - self.nyquist) / 2.0, even - odd]
    }

    fn evaluate(self, sin_half: f64, cos_half: f64) -> (f64, f64) {
        // Multiply each quadratic in z^-1 by z, which cancels in the ratio.
        // Using the response at DC and Nyquist preserves zeros at the edges.
        (
            self.dc * cos_half.powi(2) - self.nyquist * sin_half.powi(2),
            self.sine * 2.0 * sin_half * cos_half,
        )
    }
}

impl BiquadFrequencyResponse {
    pub fn new(
        kind: BiquadFilterType,
        sample_rate: f64,
        frequency: f64,
        detune: f64,
        q: f64,
        gain: f64,
    ) -> Self {
        let nyquist = sample_rate / 2.0;
        Self {
            nyquist,
            transfer: transfer(kind, cutoff(frequency, detune, nyquist), q, gain),
        }
    }

    pub fn at(&self, frequency: f64) -> (f32, f32) {
        if !(0.0..=self.nyquist).contains(&frequency) {
            return (f32::NAN, f32::NAN);
        }
        let (numerator, denominator) = match self.transfer {
            Transfer::Constant(value) if value < 0.0 => {
                return (-value as f32, std::f32::consts::PI);
            }
            Transfer::Constant(value) => return (value as f32, 0.0),
            Transfer::Filter {
                numerator,
                denominator,
            } => (numerator, denominator),
        };
        let (sin_half, cos_half) = if frequency == self.nyquist {
            (1.0, 0.0)
        } else {
            (PI / 2.0 * frequency / self.nyquist).sin_cos()
        };
        let (nr, ni) = numerator.evaluate(sin_half, cos_half);
        let (dr, di) = denominator.evaluate(sin_half, cos_half);
        let magnitude = nr.hypot(ni);
        let denominator = dr.hypot(di);
        if magnitude == 0.0 && denominator > 0.0 {
            return (0.0, 0.0);
        }
        let (dr, di) = (dr / denominator, di / denominator);
        let phase = (ni * dr - nr * di).atan2(nr * dr + ni * di);
        ((magnitude / denominator) as f32, phase as f32)
    }
}

fn cutoff(frequency: f64, detune: f64, nyquist: f64) -> f64 {
    (frequency * 2.0_f64.powf(detune / 1200.0)).clamp(0.0, nyquist) / nyquist
}

pub struct Biquad {
    kind: BiquadFilterType,
    pub(super) parameters: [Param; 4],
    pub(super) state: BiquadState,
    coefficients: Option<([f32; 4], Coefficients)>,
    input_samples: Vec<f64>,
}

impl Biquad {
    pub fn new(kind: BiquadFilterType, parameters: [Param; 4], type_revision: u64) -> Self {
        Self {
            kind,
            parameters,
            state: BiquadState {
                type_revision,
                ..BiquadState::default()
            },
            coefficients: None,
            input_samples: Vec::new(),
        }
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        for param in &mut self.parameters {
            param.begin_quantum(frame);
        }
    }

    pub(super) fn parameter_values(&self) -> [f32; 4] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn storage_samples(&self, channels: usize) -> usize {
        // Each channel can hold a running history, a decaying history, and a
        // sample awaiting speaker mixing while the channel count decreases.
        let current = self.state.current.capacity().max(channels);
        let tail = self.state.tail.capacity().max(channels);
        let scratch = self.input_samples.capacity().max(channels);
        ((current + tail) * size_of::<History>() + scratch * size_of::<f64>()) / size_of::<f32>()
    }

    pub(super) fn render(
        &mut self,
        start: usize,
        end: usize,
        rate: f64,
        speakers: bool,
        output: &mut [Block],
    ) {
        let mut frame = start;
        while frame < end {
            let values = self.parameters.each_mut().map(|param| param.at(frame));
            let span_end = self
                .parameters
                .iter_mut()
                .filter_map(Param::next_change)
                .fold(end, usize::min);
            let coefficients = match self.coefficients {
                Some((previous, coefficients)) if values == previous => coefficients,
                _ => {
                    let [frequency, detune, q, gain] = values.map(f64::from);
                    let transfer =
                        transfer(self.kind, cutoff(frequency, detune, rate / 2.0), q, gain);
                    let coefficients = Coefficients::from(transfer);
                    self.coefficients = Some((values, coefficients));
                    coefficients
                }
            };
            let range = frame - start..span_end - start;
            if self.state.tail.is_empty() {
                for (state, channel) in self.state.current.iter_mut().zip(&mut *output) {
                    for sample in &mut channel[range.clone()] {
                        *sample = coefficients.tick(state, f64::from(*sample)) as f32;
                    }
                }
            } else {
                self.input_samples.reserve_exact(
                    self.state
                        .current
                        .len()
                        .saturating_sub(self.input_samples.len()),
                );
                self.input_samples.resize(self.state.current.len(), 0.0);
                let routes = speaker_mix_routes(speakers, self.input_samples.len(), output.len());
                for offset in range {
                    for ((sample, state), input) in self
                        .input_samples
                        .iter_mut()
                        .zip(&mut self.state.current)
                        .zip(&*output)
                    {
                        *sample = coefficients.tick(state, f64::from(input[offset]));
                    }
                    for (state, channel) in self.state.tail.iter_mut().zip(&mut *output) {
                        channel[offset] = coefficients.tick(state, 0.0) as f32;
                    }
                    if let Some(routes) = routes {
                        for &(source, target, gain) in routes {
                            output[target][offset] +=
                                (self.input_samples[source] * f64::from(gain)) as f32;
                        }
                    } else {
                        for (channel, sample) in output.iter_mut().zip(&self.input_samples) {
                            channel[offset] += *sample as f32;
                        }
                    }
                }
            }
            frame = span_end;
        }
    }
}

#[derive(Default)]
pub(super) struct BiquadState {
    type_revision: u64,
    current: Vec<History>,
    tail: Vec<History>,
}

impl BiquadState {
    pub(super) fn restore(&mut self, previous: Self) {
        // Changing the filter type resets its memory. A revision detects a
        // change even if the script switches back before rendering resumes.
        if self.type_revision == previous.type_revision {
            *self = previous;
        }
    }

    pub(super) fn width(&self) -> usize {
        self.current.len().max(self.tail.len())
    }

    pub(super) fn retained_samples(&self) -> usize {
        (self.current.capacity() + self.tail.capacity()) * size_of::<History>() / size_of::<f32>()
    }

    pub(super) fn has_tail(&self) -> bool {
        self.current
            .iter()
            .chain(&self.tail)
            .any(|history| !history.is_silent())
    }

    pub(super) fn set_input_channels(&mut self, channels: usize, speakers: bool) {
        if self.tail.iter().all(History::is_silent) {
            self.tail.clear();
        }
        if channels < self.current.len() {
            // Older, wider input keeps contributing to the original output
            // channels as it decays. Start filtering the narrower input with
            // its own history so its width can take effect once the tail ends.
            if self.current.iter().any(|history| !history.is_silent()) {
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
    }
}

fn mix_histories(source: &[History], target: &mut [History], speakers: bool) {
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

type History = super::filter_channels::History<2>;

impl History {
    fn add(&mut self, other: Self, gain: f64) {
        for i in 0..2 {
            self.input[i] += other.input[i] * gain;
            self.output[i] += other.output[i] * gain;
        }
    }

    fn is_silent(&self) -> bool {
        self.input
            .iter()
            .chain(&self.output)
            .all(|value| value.abs() < f64::from(f32::MIN_POSITIVE))
    }
}

#[derive(Clone, Copy)]
struct Coefficients {
    feedforward: [f64; 3],
    feedback: [f64; 2],
}

impl Coefficients {
    fn tick(self, state: &mut History, input: f64) -> f64 {
        let [b0, b1, b2] = self.feedforward;
        let [a1, a2] = self.feedback;
        let [x1, x2] = state.input;
        let [y1, y2] = state.output;
        let output = b0 * input + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        state.input = [input, x1];
        state.output = [output, y1];
        output
    }
}

impl From<Transfer> for Coefficients {
    fn from(transfer: Transfer) -> Self {
        match transfer {
            Transfer::Constant(value) => Self {
                feedforward: [value, 0.0, 0.0],
                feedback: [0.0, 0.0],
            },
            Transfer::Filter {
                numerator,
                denominator,
            } => {
                let [a0, a1, a2] = denominator.coefficients();
                Self {
                    feedforward: numerator.coefficients().map(|value| value / a0),
                    feedback: [a1 / a0, a2 / a0],
                }
            }
        }
    }
}

fn transfer(kind: BiquadFilterType, cutoff: f64, q: f64, gain: f64) -> Transfer {
    use BiquadFilterType::*;

    let amplitude = 10.0_f64.powf(gain / 40.0);
    if cutoff == 0.0 || cutoff == 1.0 {
        // At these limits common factors cancel, leaving a constant response.
        return Transfer::Constant(match (kind, cutoff == 0.0) {
            (Lowpass, true) | (Highpass, false) | (Bandpass, _) => 0.0,
            (Lowshelf, false) | (Highshelf, true) => amplitude.powi(2),
            _ => 1.0,
        });
    }
    if q <= 0.0 {
        match kind {
            Bandpass => return Transfer::Constant(1.0),
            Notch => return Transfer::Constant(0.0),
            Allpass => return Transfer::Constant(-1.0),
            Peaking => return Transfer::Constant(amplitude.powi(2)),
            _ => {}
        }
    }
    // Keep the transfer coefficients finite after very large negative gain.
    // At this floor the gain already rounds to zero in the Float32 output.
    let amplitude = amplitude.max(f64::from(f32::MIN_POSITIVE).powi(2));
    let (sin_half, cos_half) = (PI / 2.0 * cutoff).sin_cos();
    let dc = 4.0 * sin_half.powi(2);
    let nyquist = 4.0 * cos_half.powi(2);
    let sin = 2.0 * sin_half * cos_half;
    let (numerator, denominator) = match kind {
        Lowpass | Highpass => {
            let q_limit = 20.0 * f64::from(f32::MAX).log10();
            let linear_q = 10.0_f64.powf(q.clamp(-q_limit, q_limit) / 20.0);
            let denominator = Polynomial {
                dc,
                nyquist,
                sine: sin / linear_q,
            };
            let numerator = Polynomial {
                dc: if kind == Lowpass { dc } else { 0.0 },
                nyquist: if kind == Highpass { nyquist } else { 0.0 },
                sine: 0.0,
            };
            (numerator, denominator)
        }
        Bandpass | Notch | Allpass | Peaking => {
            let sine = sin / q;
            let mut denominator = Polynomial { dc, nyquist, sine };
            let numerator = match kind {
                Bandpass => Polynomial {
                    dc: 0.0,
                    nyquist: 0.0,
                    sine,
                },
                Notch => Polynomial {
                    sine: 0.0,
                    ..denominator
                },
                Allpass => Polynomial {
                    sine: -sine,
                    ..denominator
                },
                Peaking => {
                    denominator.sine = sine / amplitude;
                    Polynomial {
                        sine: sine * amplitude,
                        ..denominator
                    }
                }
                _ => unreachable!(),
            };
            (numerator, denominator)
        }
        Lowshelf | Highshelf => {
            let sine = 2.0 * sin * (amplitude / 2.0).sqrt();
            let denominator = Polynomial {
                dc: if kind == Lowshelf { dc } else { dc * amplitude },
                nyquist: if kind == Highshelf {
                    nyquist
                } else {
                    nyquist * amplitude
                },
                sine,
            };
            let numerator = Polynomial {
                dc: dc
                    * if kind == Lowshelf {
                        amplitude.powi(2)
                    } else {
                        amplitude
                    },
                nyquist: nyquist
                    * if kind == Highshelf {
                        amplitude.powi(2)
                    } else {
                        amplitude
                    },
                sine: sine * amplitude,
            };
            (numerator, denominator)
        }
    };
    Transfer::Filter {
        numerator,
        denominator,
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn biquad_uses_both_delayed_samples_and_starts_new_channels_silent() {
        let coefficients = Coefficients {
            feedforward: [1.0, 0.5, 0.25],
            feedback: [-0.5, 0.25],
        };
        let mut left = History::default();
        let mut right = History::default();
        for (input, expected) in [(1.0, 1.0), (0.0, 1.0), (0.0, 0.5), (0.0, 0.0)] {
            assert_eq!(coefficients.tick(&mut left, input), expected);
            assert_eq!(coefficients.tick(&mut right, 0.0), 0.0);
        }
    }
}
