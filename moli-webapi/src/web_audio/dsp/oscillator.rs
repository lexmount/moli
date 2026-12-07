use super::{Param, fft, first_frame};
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

const TABLE_BANDS: usize = 11;
const MAX_HARMONICS: usize = 1 << (TABLE_BANDS - 1);

#[derive(Clone, Copy)]
pub(in crate::web_audio) enum Waveform {
    Sine,
    Square,
    Sawtooth,
    Triangle,
}

pub(in crate::web_audio) struct Oscillator {
    waveform: Waveform,
    frequency: Param,
    detune: Param,
    start_time: f64,
    first: usize,
    end: usize,
    phase: f64,
    tables: [Vec<f32>; TABLE_BANDS],
}

impl Oscillator {
    pub(in crate::web_audio) fn new(
        waveform: Waveform,
        frequency: Param,
        detune: Param,
        start_time: f64,
        stop_time: f64,
        rate: f64,
    ) -> Self {
        Self {
            waveform,
            frequency,
            detune,
            start_time,
            first: first_frame(start_time, rate),
            end: first_frame(stop_time, rate),
            phase: 0.0,
            tables: std::array::from_fn(|_| Vec::new()),
        }
    }

    pub(super) fn max_table_samples(&self) -> usize {
        if matches!(self.waveform, Waveform::Sine) {
            0
        } else {
            (0..TABLE_BANDS).map(|band| table_size(1 << band)).sum()
        }
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        self.frequency.begin_quantum(frame);
        self.detune.begin_quantum(frame);
    }

    pub(super) fn parameter_values(&self) -> [f32; 2] {
        [self.frequency.current_value(), self.detune.current_value()]
    }

    pub(super) fn render(&mut self, start: usize, output: &mut [f32], rate: f64) {
        let first = self.first.max(start);
        let end = self.end.min(start + output.len());
        for frame in first..end {
            let nyquist = rate / 2.0;
            let frequency = self.frequency.at(frame) * (self.detune.at(frame) / 1200.0).exp2();
            let frequency = frequency.clamp(-nyquist, nyquist);
            if frame == self.first {
                // Preserve the phase of a start between two sample times.
                self.phase = ((frame as f64 / rate - self.start_time) * frequency).rem_euclid(1.0);
            }
            output[frame - start] = self.sample(frequency, nyquist);
            self.phase = (self.phase + frequency / rate).rem_euclid(1.0);
        }
    }

    fn sample(&mut self, frequency: f64, nyquist: f64) -> f32 {
        if matches!(self.waveform, Waveform::Sine) {
            return (self.phase * TAU).sin() as f32;
        }
        // Use octave-spaced bands so continuous detune normally reuses the
        // table. Every retained partial stays at or below Nyquist.
        let limit = ((nyquist / frequency.abs()) as usize).clamp(1, MAX_HARMONICS);
        let band = limit.ilog2() as usize;
        let table = &mut self.tables[band];
        if table.is_empty() {
            *table = wavetable(self.waveform, 1 << band);
        }
        let position = self.phase * table.len() as f64;
        let index = position as usize;
        let fraction = (position - index as f64) as f32;
        let mask = table.len() - 1;
        let a = table[index & mask];
        let b = table[(index + 1) & mask];
        a + fraction * (b - a)
    }
}

fn table_size(harmonics: usize) -> usize {
    (4 * harmonics).max(128)
}

fn wavetable(waveform: Waveform, harmonics: usize) -> Vec<f32> {
    static SQUARE_PEAK: OnceLock<f64> = OnceLock::new();
    static SAWTOOTH_PEAK: OnceLock<f64> = OnceLock::new();
    static TRIANGLE_PEAK: OnceLock<f64> = OnceLock::new();
    let peak = match waveform {
        Waveform::Square => &SQUARE_PEAK,
        Waveform::Sawtooth => &SAWTOOTH_PEAK,
        Waveform::Triangle => &TRIANGLE_PEAK,
        Waveform::Sine => unreachable!("Sine oscillators do not use tables"),
    };
    let table = unnormalized_wavetable(waveform, harmonics);
    // Every band uses the peak of the full waveform, so removing partials
    // at a band boundary leaves the remaining coefficients unchanged.
    let peak = *peak.get_or_init(|| {
        if harmonics == MAX_HARMONICS {
            table_peak(&table)
        } else {
            table_peak(&unnormalized_wavetable(waveform, MAX_HARMONICS))
        }
    });
    table
        .iter()
        .map(|sample| (sample.re / peak) as f32)
        .collect()
}

fn table_peak(table: &[fft::Complex]) -> f64 {
    table
        .iter()
        .fold(0.0_f64, |peak, sample| peak.max(sample.re.abs()))
}

fn unnormalized_wavetable(waveform: Waveform, harmonics: usize) -> Vec<fft::Complex> {
    let size = table_size(harmonics);
    let mut coefficients = vec![fft::Complex::default(); size];
    for harmonic in 1..=harmonics {
        let order = harmonic as f64;
        let odd = !harmonic.is_multiple_of(2);
        let amplitude = match waveform {
            Waveform::Square if odd => 4.0 / (PI * order),
            Waveform::Triangle if odd => {
                let sign = if harmonic % 4 == 1 { 1.0 } else { -1.0 };
                sign * 8.0 / (PI * order).powi(2)
            }
            Waveform::Sawtooth => {
                let sign = if odd { 1.0 } else { -1.0 };
                sign * 2.0 / (PI * order)
            }
            _ => 0.0,
        };
        coefficients[harmonic].im = -amplitude / 2.0;
        coefficients[size - harmonic].im = amplitude / 2.0;
    }
    fft::transform(&mut coefficients, true);
    coefficients
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_audio_bands_keep_the_same_fundamental_gain() {
        let fundamental = |samples: &[f32]| {
            let len = samples.len() as f64;
            samples
                .iter()
                .enumerate()
                .map(|(i, sample)| f64::from(*sample) * (TAU * i as f64 / len).sin())
                .sum::<f64>()
                * 2.0
                / len
        };
        for waveform in [Waveform::Square, Waveform::Sawtooth, Waveform::Triangle] {
            let low_bandwidth = fundamental(&wavetable(waveform, 1));
            let high_bandwidth = fundamental(&wavetable(waveform, 8));
            assert!((low_bandwidth - high_bandwidth).abs() < 1e-6);
        }
    }
}
