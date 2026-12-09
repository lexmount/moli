// The wavetable bands and interpolation follow Blink's PeriodicWaveHandler
// and OscillatorHandler. See licenses/Blink-WebAudio.txt.

use super::{Param, RenderError, fft, first_frame};
use std::collections::HashMap;
use std::sync::Arc;

const BANDS_PER_OCTAVE: usize = 3;

#[derive(Clone)]
pub enum Waveform {
    Sine,
    Square,
    Sawtooth,
    Triangle,
    Custom(Arc<PeriodicWave>),
}

impl Waveform {
    const BUILTIN_COUNT: usize = 4;

    fn builtin_index(&self) -> usize {
        match self {
            Self::Sine => 0,
            Self::Square => 1,
            Self::Sawtooth => 2,
            Self::Triangle => 3,
            Self::Custom(_) => unreachable!("Custom waveforms have their own cache"),
        }
    }
}

/// Cosine and sine coefficients beginning at the fundamental.
pub struct PeriodicWave {
    coefficients: Vec<[f32; 2]>,
    harmonics: usize,
    normalize: bool,
}

impl PeriodicWave {
    pub fn new(coefficients: Vec<[f32; 2]>, normalize: bool) -> Self {
        let harmonics = coefficients
            .iter()
            .rposition(|&pair| pair != [0.0; 2])
            .map_or(0, |index| index + 1);
        Self {
            coefficients,
            harmonics,
            normalize,
        }
    }

    fn table_size(&self, minimum: usize) -> usize {
        // Keep enough points per period of the highest supplied harmonic for
        // polynomial interpolation, including the required 8192 coefficients.
        minimum.max(16 * self.harmonics.next_power_of_two())
    }
}

pub struct Oscillator {
    waveform: Waveform,
    pub(super) parameters: [Param; 2],
    start_offset: f64,
    first: usize,
    end: usize,
    pub(super) phase: f64,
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
            phase: 0.0,
        }
    }

    pub(super) fn waveform(&self) -> &Waveform {
        &self.waveform
    }

    pub(super) fn additional_work_per_frame(&self) -> usize {
        // Custom tables always interpolate both bands with five samples each.
        10 * usize::from(matches!(self.waveform, Waveform::Custom(_)))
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

    pub(super) fn render(
        &mut self,
        start: usize,
        output: &mut [f32],
        tables: &mut WaveTables,
        work: &mut usize,
    ) -> Result<(), RenderError> {
        let mut frame = self.first.max(start);
        let end = self.end.min(start + output.len());
        let custom = matches!(self.waveform, Waveform::Custom(_));
        let size = tables.size_for(&self.waveform) as f64;
        let inverse_size = size.recip();
        let rate_scale = size as f32 / tables.rate;
        let phase_scale = if custom {
            size / f64::from(tables.rate)
        } else {
            f64::from(rate_scale)
        };
        let mut position = self.phase * size;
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
            let increment = frequency * rate_scale;
            let step = if custom {
                f64::from(frequency) * phase_scale
            } else {
                f64::from(increment)
            };
            if frame == self.first {
                // Preserve the phase of a start between two sample times.
                position =
                    (self.start_offset * f64::from(frequency) * phase_scale).rem_euclid(size);
            }

            // These controls are constant until the next automation event.
            let span_end = end
                .min(frequency_param.next_change().unwrap_or(end))
                .min(detune.next_change().unwrap_or(end));
            let pair = tables.select(&self.waveform, frequency, work)?;
            for sample in &mut output[frame - start..span_end - start] {
                *sample = pair.sample(position, increment.abs(), custom);
                position += step;
                position -= (position * inverse_size).floor() * size;
            }
            frame = span_end;
        }
        // Store phase independently of the size of the selected wavetable.
        self.phase = position * inverse_size;
        Ok(())
    }
}

/// Waves are shared by all oscillators in one render session. Each
/// shape uses one normalization and materializes its bands only as needed.
pub(super) struct WaveTables {
    size: usize,
    rate: f32,
    nyquist: f32,
    shapes: [WaveformTables; Waveform::BUILTIN_COUNT],
    used_shapes: [bool; Waveform::BUILTIN_COUNT],
    custom: HashMap<usize, CustomTables>,
}

#[derive(Default)]
struct WaveformTables {
    scale: f32,
    bands: Vec<Vec<f32>>,
}

#[derive(Default)]
struct CustomTables {
    scale: f64,
    bands: HashMap<usize, Vec<f32>>,
    size: usize,
    harmonics: usize,
    coefficient_samples: usize,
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
            rate,
            nyquist: rate * 0.5,
            shapes: std::array::from_fn(|_| WaveformTables::default()),
            used_shapes: [false; Waveform::BUILTIN_COUNT],
            custom: HashMap::new(),
        }
    }

    fn size_for(&self, waveform: &Waveform) -> usize {
        match waveform {
            Waveform::Custom(wave) => wave.table_size(self.size),
            _ => self.size,
        }
    }

    pub(super) fn reset_custom(&mut self) {
        // Custom-wave identities belong to the current graph snapshot.
        self.custom.clear();
    }

    pub(super) fn reserve(&mut self, waveform: &Waveform) {
        if let Waveform::Custom(wave) = waveform {
            self.custom
                .entry(Arc::as_ptr(wave) as usize)
                .or_insert_with(|| CustomTables {
                    size: wave.table_size(self.size),
                    harmonics: wave.harmonics,
                    coefficient_samples: 2 * wave.coefficients.capacity(),
                    ..CustomTables::default()
                });
        } else {
            self.used_shapes[waveform.builtin_index()] = true;
        }
    }

    pub(super) fn max_samples(&self) -> usize {
        let [sine, square, sawtooth, triangle] = self.used_shapes;
        let other_shapes = [square, sawtooth, triangle]
            .into_iter()
            .filter(|&used| used)
            .count();
        let tables = 2 * usize::from(sine) + other_shapes * band_count(self.size);
        let mut storage = tables * self.size;
        let mut largest = if tables == 0 { 0 } else { self.size };
        for wave in self.custom.values() {
            storage = storage.saturating_add(wave.max_samples());
            largest = largest.max(wave.size);
        }
        let scratch = largest * size_of::<fft::Complex>() / size_of::<f32>();
        storage.saturating_add(scratch)
    }

    fn select(
        &mut self,
        waveform: &Waveform,
        frequency: f32,
        work: &mut usize,
    ) -> Result<WaveTablePair<'_>, RenderError> {
        if let Waveform::Custom(wave) = waveform {
            return self
                .custom
                .get_mut(&(Arc::as_ptr(wave) as usize))
                .expect("Custom waveform must be accounted for before rendering")
                .select(wave, self.rate, frequency, work);
        }
        let bands = band_count(self.size);
        let (higher_band, lower_band, blend) = select_bands(self.size, self.rate, frequency);
        let table_index = |band| {
            // Until the fundamental is culled, every sine band is identical.
            if matches!(waveform, Waveform::Sine) {
                if band <= bands - BANDS_PER_OCTAVE {
                    0
                } else {
                    bands - 1
                }
            } else {
                band
            }
        };
        let higher = table_index(higher_band);
        let lower = table_index(lower_band);
        let shape = &mut self.shapes[waveform.builtin_index()];
        if shape.bands.is_empty() {
            shape.bands.resize_with(bands, Vec::new);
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
        Ok(WaveTablePair {
            higher: &shape.bands[higher],
            lower: &shape.bands[lower],
            blend,
        })
    }
}

impl CustomTables {
    fn max_samples(&self) -> usize {
        let mut previous = usize::MAX;
        let mut tables = 0usize;
        for band in 0..band_count(self.size) {
            let partials = band_partials(self.size, band).min(self.harmonics);
            if partials != previous {
                tables += 1;
                previous = partials;
            }
        }
        self.size
            .saturating_mul(tables)
            .saturating_add(self.coefficient_samples)
    }

    fn select(
        &mut self,
        wave: &PeriodicWave,
        rate: f32,
        frequency: f32,
        work: &mut usize,
    ) -> Result<WaveTablePair<'_>, RenderError> {
        let (higher, lower, blend) = select_bands(self.size, rate, frequency);
        let higher = band_partials(self.size, higher).min(self.harmonics);
        let lower = band_partials(self.size, lower).min(self.harmonics);
        if self.bands.is_empty() {
            self.scale = 1.0;
            if wave.normalize {
                let full = custom_table(wave, self.size, self.harmonics, work)?;
                let peak = full
                    .iter()
                    .fold(0.0_f64, |peak, sample| peak.max(sample.re.abs()));
                if peak != 0.0 {
                    self.scale = peak.recip();
                }
                self.bands
                    .insert(self.harmonics, scaled_table(full, self.scale));
            }
        }
        for partials in [higher, lower] {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.bands.entry(partials) {
                let table = custom_table(wave, self.size, partials, work)?;
                entry.insert(scaled_table(table, self.scale));
            }
        }
        Ok(WaveTablePair {
            higher: &self.bands[&higher],
            lower: &self.bands[&lower],
            blend,
        })
    }
}

fn band_count(size: usize) -> usize {
    BANDS_PER_OCTAVE * size.ilog2() as usize
}

fn select_bands(size: usize, rate: f32, frequency: f32) -> (usize, usize, f32) {
    let ratio = if frequency == 0.0 {
        0.5
    } else {
        frequency.abs() / (rate / size as f32)
    };
    let last = band_count(size) - 1;
    let position = (1.0 + ratio.log2() * BANDS_PER_OCTAVE as f32).clamp(0.0, last as f32);
    let higher = position as usize;
    (higher, (higher + 1).min(last), position - higher as f32)
}

fn scaled_table(values: Vec<fft::Complex>, scale: f64) -> Vec<f32> {
    values
        .into_iter()
        .map(|sample| (sample.re * scale) as f32)
        .collect()
}

fn custom_table(
    wave: &PeriodicWave,
    size: usize,
    partials: usize,
    work: &mut usize,
) -> Result<Vec<fft::Complex>, RenderError> {
    let butterflies = if partials == 0 {
        0
    } else {
        (size / 2) * size.ilog2() as usize
    };
    *work = work
        .checked_sub(size + butterflies)
        .ok_or(RenderError::Capacity)?;
    Ok(table_spectrum(size, partials, |harmonic| {
        wave.coefficients[harmonic - 1]
    }))
}

struct WaveTablePair<'a> {
    higher: &'a [f32],
    lower: &'a [f32],
    blend: f32,
}

impl WaveTablePair<'_> {
    fn sample(&self, position: f64, increment: f32, custom: bool) -> f32 {
        let index = position as usize;
        let mask = self.higher.len() - 1;
        if !custom && increment >= 0.3 {
            let fraction = position as f32 - index as f32;
            let at = index & mask;
            let next = (index + 1) & mask;
            let high = self.higher[at] + fraction * (self.higher[next] - self.higher[at]);
            let low = self.lower[at] + fraction * (self.lower[next] - self.lower[at]);
            return high + self.blend * (low - high);
        }

        // The polynomial keeps small phase steps smooth and preserves the
        // upper harmonics of custom wavetables between their sample points.
        let t = position - index as f64;
        let t2 = t * t;
        if !custom && increment >= 0.16 {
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

fn band_partials(size: usize, band: usize) -> usize {
    let nyquist = size / 2;
    let cutoff = 2.0_f32.powf(-(band as f32) / BANDS_PER_OCTAVE as f32);
    ((cutoff * nyquist as f32) as usize).min(nyquist - 1)
}

fn band_table(waveform: &Waveform, size: usize, band: usize) -> Vec<f32> {
    scaled_table(
        table_spectrum(size, band_partials(size, band), |harmonic| {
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
            [0.0, amplitude]
        }),
        1.0,
    )
}

fn table_spectrum(
    size: usize,
    partials: usize,
    coefficients: impl Fn(usize) -> [f32; 2],
) -> Vec<fft::Complex> {
    let mut bins = vec![fft::Complex::default(); size];
    if partials == 0 {
        return bins;
    }
    for harmonic in 1..=partials {
        let [real, imaginary] = coefficients(harmonic).map(|value| f64::from(value) * 0.5);
        bins[harmonic] = fft::Complex {
            re: real,
            im: -imaginary,
        };
        bins[size - harmonic] = fft::Complex {
            re: real,
            im: imaginary,
        };
    }
    fft::transform(&mut bins, true);
    bins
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
            let mut work = usize::MAX;
            oscillator.begin_quantum(0);
            assert!(
                oscillator
                    .render(0, &mut samples, &mut tables, &mut work)
                    .is_ok()
            );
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
            let mut work = usize::MAX;
            let pair = tables
                .select(&waveform, 256.0, &mut work)
                .ok()
                .expect("built-in oscillator table");
            assert!((fundamental(pair.higher) - fundamental(pair.lower)).abs() < 1e-6);
        }
    }
}
