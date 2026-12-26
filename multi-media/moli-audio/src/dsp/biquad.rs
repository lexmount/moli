use super::{Param, render::Block};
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
    parameters: [Param; 4],
    history: Vec<History>,
    coefficients: Option<([f32; 4], Coefficients)>,
}

impl Biquad {
    pub fn new(kind: BiquadFilterType, parameters: [Param; 4]) -> Self {
        Self {
            kind,
            parameters,
            history: Vec::new(),
            coefficients: None,
        }
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        for parameter in &mut self.parameters {
            parameter.begin_quantum(frame);
        }
    }

    pub(super) fn parameter_values(&self) -> [f32; 4] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn storage_samples(channels: usize) -> usize {
        channels * size_of::<History>() / size_of::<f32>()
    }

    pub(super) fn render(&mut self, start: usize, end: usize, rate: f64, output: &mut [Block]) {
        self.history.resize(output.len(), History::default());
        let mut frame = start;
        while frame < end {
            let values = self
                .parameters
                .each_mut()
                .map(|parameter| parameter.at(frame));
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
            for (history, channel) in self.history.iter_mut().zip(&mut *output) {
                let samples = &mut channel[frame - start..span_end - start];
                // A quiet channel can still have delayed input or feedback.
                if samples.len() > 1
                    && history.input == [0.0; 2]
                    && history.output == [0.0; 2]
                    && samples.iter().all(|&sample| sample == 0.0)
                    && coefficients
                        .feedforward
                        .iter()
                        .chain(&coefficients.feedback)
                        .all(|value| value.is_finite())
                {
                    continue;
                }
                for sample in samples {
                    *sample = coefficients.tick(history, f64::from(*sample)) as f32;
                }
            }
            frame = span_end;
        }
    }
}

type History = super::filter_channels::History<2>;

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
    fn silent_biquad_channels_keep_automation_and_pending_feedback() {
        let mut filter = Biquad::new(
            BiquadFilterType::Lowpass,
            [
                Param::new(500.0, vec![(64, 1000.0)], false),
                Param::new(0.0, vec![], false),
                Param::new(1.0, vec![], false),
                Param::new(0.0, vec![], false),
            ],
        );
        let mut data = [[0.0; 128]; 2];
        data[0][127] = 1.0;
        filter.begin_quantum(0);
        filter.render(0, 128, 8000.0, &mut data);
        assert_eq!(filter.coefficients.unwrap().0[0], 1000.0);
        data[0].fill(0.0);
        filter.begin_quantum(128);
        filter.render(128, 256, 8000.0, &mut data);
        assert_ne!(data[0][0], 0.0);
        assert_eq!(data[1], [0.0; 128]);
    }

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
