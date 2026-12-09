// The wavetable bands and interpolation follow Blink's PeriodicWaveHandler
// and OscillatorHandler. See licenses/Blink-WebAudio.txt.

use super::{Param, fft, first_frame};

const BANDS_PER_OCTAVE: usize = 3;

#[derive(Clone, Copy)]
pub enum Waveform {
    Sine,
    Square,
    Sawtooth,
    Triangle,
}

impl Waveform {
    pub(super) const COUNT: usize = 4;
}

pub struct Oscillator {
    waveform: Waveform,
    pub(super) parameters: [Param; 2],
    start_offset: f64,
    first: usize,
    end: usize,
    pub(super) position: f64,
}

impl Oscillator {
    pub fn new(
        waveform: Waveform,
        frequency: Param,
        detune: Param,
        start_time: f64,
        stop_time: f64,
        rate: f64,
    ) -> Self {
        let first = first_frame(start_time, rate);
        Self {
            waveform,
            parameters: [frequency, detune],
            start_offset: first as f64 - start_time * rate,
            first,
            end: first_frame(stop_time, rate),
            position: 0.0,
        }
    }

    pub(super) fn waveform(&self) -> Waveform {
        self.waveform
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        for param in &mut self.parameters {
            param.begin_quantum(frame);
        }
    }

    pub(super) fn is_playing(&self, start: usize, end: usize) -> bool {
        self.first < end && self.end > start
    }

    pub(super) fn parameter_values(&self) -> [f32; 2] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn render(&mut self, start: usize, output: &mut [f32], tables: &mut WaveTables) {
        let mut frame = self.first.max(start);
        let end = self.end.min(start + output.len());
        let size = tables.size as f64;
        let inverse_size = size.recip();
        let [frequency_param, detune] = &mut self.parameters;
        while frame < end {
            let detune_scale = (detune.at(frame) / 1200.0).exp2();
            let frequency = frequency_param.at(frame) * detune_scale;
            let nyquist = tables.nyquist;
            let frequency = if frequency.is_nan() {
                nyquist
            } else {
                frequency.clamp(-nyquist, nyquist)
            };
            let increment = frequency * tables.rate_scale;
            if frame == self.first {
                // Preserve the phase of a start between two sample times.
                self.position =
                    (self.start_offset * f64::from(frequency) * f64::from(tables.rate_scale))
                        .rem_euclid(size);
            }

            // These controls are constant until the next automation event.
            let span_end = end
                .min(frequency_param.next_change().unwrap_or(end))
                .min(detune.next_change().unwrap_or(end));
            let pair = tables.select(self.waveform, frequency);
            for sample in &mut output[frame - start..span_end - start] {
                *sample = pair.sample(self.position, increment.abs());
                self.position += f64::from(increment);
                self.position -= (self.position * inverse_size).floor() * size;
            }
            frame = span_end;
        }
    }
}

/// Built-in waves are shared by all oscillators in one offline render. Each
/// shape uses one normalization and materializes its bands only as needed.
pub(super) struct WaveTables {
    size: usize,
    bands: usize,
    rate_scale: f32,
    nyquist: f32,
    lowest_frequency: f32,
    shapes: [WaveformTables; Waveform::COUNT],
}

#[derive(Default)]
struct WaveformTables {
    scale: f32,
    bands: Vec<Vec<f32>>,
}

impl WaveTables {
    pub(super) fn new(rate: f64) -> Self {
        let rate = rate as f32;
        let size: usize = if rate <= 24_000.0 {
            2048
        } else if rate <= 88_200.0 {
            4096
        } else {
            16_384
        };
        Self {
            size,
            bands: BANDS_PER_OCTAVE * size.ilog2() as usize,
            rate_scale: size as f32 / rate,
            nyquist: rate * 0.5,
            lowest_frequency: rate / size as f32,
            shapes: std::array::from_fn(|_| WaveformTables::default()),
        }
    }

    pub(super) fn max_samples(&self, used_shapes: [bool; Waveform::COUNT]) -> usize {
        let [sine, square, sawtooth, triangle] = used_shapes;
        let other_shapes = [square, sawtooth, triangle]
            .into_iter()
            .filter(|&used| used)
            .count();
        let tables = 2 * usize::from(sine) + other_shapes * self.bands;
        if tables == 0 {
            return 0;
        }
        let scratch = self.size * size_of::<fft::Complex>() / size_of::<f32>();
        tables * self.size + scratch
    }

    fn select(&mut self, waveform: Waveform, frequency: f32) -> WaveTablePair<'_> {
        let ratio = if frequency == 0.0 {
            0.5
        } else {
            frequency.abs() / self.lowest_frequency
        };
        let position =
            (1.0 + ratio.log2() * BANDS_PER_OCTAVE as f32).clamp(0.0, (self.bands - 1) as f32);
        let higher_band = position as usize;
        let lower_band = (higher_band + 1).min(self.bands - 1);
        let table_index = |band| {
            // Until the fundamental is culled, every sine band is identical.
            if matches!(waveform, Waveform::Sine) {
                if band <= self.bands - BANDS_PER_OCTAVE {
                    0
                } else {
                    self.bands - 1
                }
            } else {
                band
            }
        };
        let higher = table_index(higher_band);
        let lower = table_index(lower_band);
        let shape = &mut self.shapes[waveform as usize];
        if shape.bands.is_empty() {
            shape.bands.resize_with(self.bands, Vec::new);
            let mut full = band_table(waveform, self.size, 0);
            let peak = full
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            shape.scale = peak.recip();
            for sample in &mut full {
                *sample *= shape.scale;
            }
            shape.bands[0] = full;
        }
        for index in [higher, lower] {
            if shape.bands[index].is_empty() {
                let mut table = band_table(waveform, self.size, index);
                for sample in &mut table {
                    *sample *= shape.scale;
                }
                shape.bands[index] = table;
            }
        }
        WaveTablePair {
            higher: &shape.bands[higher],
            lower: &shape.bands[lower],
            blend: position - higher_band as f32,
        }
    }
}

struct WaveTablePair<'a> {
    higher: &'a [f32],
    lower: &'a [f32],
    blend: f32,
}

impl WaveTablePair<'_> {
    fn sample(&self, position: f64, increment: f32) -> f32 {
        let index = position as usize;
        let mask = self.higher.len() - 1;
        if increment >= 0.3 {
            let fraction = position as f32 - index as f32;
            let at = index & mask;
            let next = (index + 1) & mask;
            let high = self.higher[at] + fraction * (self.higher[next] - self.higher[at]);
            let low = self.lower[at] + fraction * (self.lower[next] - self.lower[at]);
            return high + self.blend * (low - high);
        }

        // Slow oscillators traverse the table in many small steps. A local
        // Lagrange polynomial keeps those steps smooth.
        let t = position - index as f64;
        let t2 = t * t;
        if increment >= 0.16 {
            self.polynomial(
                index.wrapping_sub(1),
                [0.5 * t * (t - 1.0), 1.0 - t2, 0.5 * t * (t + 1.0)],
            )
        } else {
            self.polynomial(
                index.wrapping_sub(2),
                [
                    t * (t2 - 1.0) * (t - 2.0) / 24.0,
                    -t * (t - 1.0) * (t2 - 4.0) / 6.0,
                    (t2 - 1.0) * (t2 - 4.0) / 4.0,
                    -t * (t + 1.0) * (t2 - 4.0) / 6.0,
                    t * (t2 - 1.0) * (t + 2.0) / 24.0,
                ],
            )
        }
    }

    fn polynomial<const N: usize>(&self, start: usize, weights: [f64; N]) -> f32 {
        let mask = self.higher.len() - 1;
        let mut high = 0.0;
        let mut low = 0.0;
        for (offset, weight) in weights.into_iter().enumerate() {
            let index = start.wrapping_add(offset) & mask;
            high += weight * f64::from(self.higher[index]);
            low += weight * f64::from(self.lower[index]);
        }
        (f64::from(1.0 - self.blend) * high + f64::from(self.blend) * low) as f32
    }
}

fn band_table(waveform: Waveform, size: usize, band: usize) -> Vec<f32> {
    let nyquist = size / 2;
    let cutoff = 2.0_f32.powf(-(band as f32) / BANDS_PER_OCTAVE as f32);
    let partials = ((cutoff * nyquist as f32) as usize).min(nyquist - 1);
    let mut coefficients = vec![fft::Complex::default(); size];
    for harmonic in 1..=partials {
        let base = 2.0 / (std::f32::consts::PI * harmonic as f32);
        let odd = !harmonic.is_multiple_of(2);
        let amplitude = match waveform {
            Waveform::Sine if harmonic == 1 => 1.0,
            Waveform::Square if odd => 2.0 * base,
            Waveform::Triangle if odd => {
                let sign = if harmonic % 4 == 1 { 1.0 } else { -1.0 };
                2.0 * (base * base) * sign
            }
            Waveform::Sawtooth => base * if odd { 1.0 } else { -1.0 },
            _ => 0.0,
        };
        let imaginary = f64::from(amplitude) * 0.5;
        coefficients[harmonic].im = -imaginary;
        coefficients[size - harmonic].im = imaginary;
    }
    fft::transform(&mut coefficients, true);
    coefficients.iter().map(|sample| sample.re as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_audio_interpolates_adjacent_band_limited_tables() {
        const RATE: f64 = 48_000.0;
        let mut tables = WaveTables::new(RATE);
        // Chrome 158, 750 Hz. Include samples at both sides of the waveform
        // transition, where using a single band changes the higher harmonics.
        for (waveform, expected) in [
            (Waveform::Square, [0.831_357_1, 0.967_196_35, -0.967_196_35]),
            (
                Waveform::Sawtooth,
                [0.174_730_42, 0.934_773_56, -0.934_773_56],
            ),
            (
                Waveform::Triangle,
                [0.436_974_56, 0.062_841_94, -0.062_841_97],
            ),
        ] {
            let mut oscillator = Oscillator::new(
                waveform,
                Param::constant(750.0, false),
                Param::constant(0.0, false),
                0.0,
                f64::INFINITY,
                RATE,
            );
            let mut samples = [0.0; 64];
            oscillator.begin_quantum(0);
            oscillator.render(0, &mut samples, &mut tables);
            for (index, expected) in [7, 31, 33].into_iter().zip(expected) {
                assert!((samples[index] - expected).abs() < 0.00001);
            }
        }
    }

    #[test]
    fn offline_audio_bands_keep_the_same_fundamental_gain() {
        let fundamental = |samples: &[f32]| {
            let len = samples.len() as f64;
            samples
                .iter()
                .enumerate()
                .map(|(i, sample)| {
                    f64::from(*sample) * (std::f64::consts::TAU * i as f64 / len).sin()
                })
                .sum::<f64>()
                * 2.0
                / len
        };
        for waveform in [Waveform::Square, Waveform::Sawtooth, Waveform::Triangle] {
            let mut tables = WaveTables::new(8192.0);
            let pair = tables.select(waveform, 256.0);
            assert!((fundamental(pair.higher) - fundamental(pair.lower)).abs() < 1e-6);
        }
    }
}
