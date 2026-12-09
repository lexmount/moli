use super::{
    RenderError,
    convolver::spend,
    fft::{Complex, transform},
    render::Block,
};
use std::f64::consts::PI;

const MEASUREMENT_RATE: f64 = 44_100.0;
const MEASUREMENT_FRAMES: usize = 256;
const AZIMUTH_COUNTS: [usize; 10] = [24, 24, 24, 24, 24, 24, 24, 12, 6, 1];
const SAMPLE_BYTES: usize = size_of::<i16>();
const RESPONSES: &[u8; 187 * MEASUREMENT_FRAMES * SAMPLE_BYTES] =
    include_bytes!("../../assets/hrtf/irc-composite-c-r0195.pcm");

#[derive(Clone, Copy, Default, PartialEq)]
struct Direction {
    azimuth: f64,
    elevation: f64,
}

pub(super) struct Hrtf {
    rate_ratio: f64,
    impulse_frames: usize,
    direction: Direction,
    gain: f64,
    tail_until: usize,
    convolution: Option<Convolution>,
}

impl Hrtf {
    pub(super) fn new(rate: f64) -> Self {
        let rate_ratio = rate / MEASUREMENT_RATE;
        Self {
            rate_ratio,
            impulse_frames: (MEASUREMENT_FRAMES as f64 * rate_ratio).ceil() as usize,
            direction: Direction::default(),
            gain: 1.0,
            tail_until: 0,
            convolution: None,
        }
    }

    fn fft_size(&self, quantum: usize) -> usize {
        (self.impulse_frames + quantum - 1).next_power_of_two()
    }

    pub(super) fn storage_samples(&self, quantum: usize) -> usize {
        self.fft_size(quantum) * Convolution::SAMPLES_PER_BIN
    }

    pub(super) fn retained_samples(&self) -> usize {
        self.convolution.as_ref().map_or(0, |state| {
            state.scratch.len() * Convolution::SAMPLES_PER_BIN
        })
    }

    pub(super) fn prepare(&mut self, quantum: usize) {
        let size = self.fft_size(quantum);
        self.convolution
            .get_or_insert_with(|| Convolution::new(size));
    }

    pub(super) fn has_tail(&self, frame: usize) -> bool {
        frame < self.tail_until
    }

    pub(super) fn begin_quantum(
        &mut self,
        start: usize,
        end: usize,
        azimuth: f64,
        elevation: f64,
        gain: f64,
    ) {
        if !self.has_tail(start)
            && let Some(state) = &mut self.convolution
        {
            state.current.direction = None;
        }
        self.direction = Direction {
            azimuth: azimuth.rem_euclid(360.0),
            elevation: elevation.clamp(-45.0, 90.0),
        };
        self.gain = gain;
        self.tail_until = end + self.impulse_frames - 1;
    }

    pub(super) fn render(
        &mut self,
        start: usize,
        end: usize,
        input_width: usize,
        output: &mut [Block],
        work: &mut usize,
    ) -> Result<(), RenderError> {
        let state = self.convolution.as_mut().expect("HRTF should be prepared");
        let length = end - start;
        if start != state.end {
            state.pending.fill([0.0; 2]);
            state.current.direction = None;
        }
        if output[..input_width]
            .iter()
            .any(|channel| channel[..length].iter().any(|&sample| sample != 0.0))
        {
            let crossfade =
                state.select(self.direction, self.rate_ratio, self.impulse_frames, work)?;
            let size = state.scratch.len();
            let frames = length + self.impulse_frames - 1;
            for ear in 0..2 {
                let input = &output[if input_width == 1 { 0 } else { ear }][..length];
                let phase = |index| {
                    if crossfade {
                        (index + 1) as f64 / length as f64
                    } else {
                        1.0
                    }
                };
                let mut accumulate = |spectrum: &[Complex],
                                      previous: bool|
                 -> Result<(), RenderError> {
                    spend(work, 2 * fft_work(size) + size + frames)?;
                    state.scratch.fill(Complex::default());
                    for (index, (value, &sample)) in state.scratch.iter_mut().zip(input).enumerate()
                    {
                        let next = phase(index);
                        let weight = if previous { 1.0 - next } else { next };
                        value.re = f64::from(sample) * self.gain * weight;
                    }
                    transform(&mut state.scratch, false);
                    for (value, kernel) in state.scratch.iter_mut().zip(spectrum) {
                        *value = Complex {
                            re: value.re * kernel.re - value.im * kernel.im,
                            im: value.re * kernel.im + value.im * kernel.re,
                        };
                    }
                    transform(&mut state.scratch, true);
                    let scale = 1.0 / size as f64;
                    for (index, value) in state.scratch[..frames].iter().enumerate() {
                        state.pending[(start + index) & (size - 1)][ear] += value.re * scale;
                    }
                    Ok(())
                };
                accumulate(&state.current.spectra[ear], false)?;
                if crossfade {
                    accumulate(&state.previous.spectra[ear], true)?;
                }
            }
        }
        let mask = state.pending.len() - 1;
        let [left, right] = output else {
            unreachable!("HRTF has two output channels while processing");
        };
        for (index, (left, right)) in left[..length]
            .iter_mut()
            .zip(&mut right[..length])
            .enumerate()
        {
            let [l, r] = std::mem::take(&mut state.pending[(start + index) & mask]);
            *left = l as f32;
            *right = r as f32;
        }
        state.end = end;
        Ok(())
    }
}

struct Convolution {
    current: Kernel,
    previous: Kernel,
    scratch: Vec<Complex>,
    pending: Vec<[f64; 2]>,
    end: usize,
}

impl Convolution {
    const SAMPLES_PER_BIN: usize =
        (5 * size_of::<Complex>() + size_of::<[f64; 2]>()) / size_of::<f32>();

    fn new(size: usize) -> Self {
        Self {
            current: Kernel::new(size),
            previous: Kernel::new(size),
            scratch: vec![Complex::default(); size],
            pending: vec![[0.0; 2]; size],
            end: 0,
        }
    }

    fn select(
        &mut self,
        direction: Direction,
        rate_ratio: f64,
        frames: usize,
        work: &mut usize,
    ) -> Result<bool, RenderError> {
        if self.current.direction == Some(direction) {
            return Ok(false);
        }
        // Crossfade the kernels over the input quantum. The overlap buffer
        // retains the response to samples sent through either filter.
        let crossfade = self.current.direction.is_some();
        if crossfade {
            std::mem::swap(&mut self.current, &mut self.previous);
        }
        if self.current.direction != Some(direction) {
            self.current.load(direction, rate_ratio, frames, work)?;
        }
        Ok(crossfade)
    }
}

struct Kernel {
    direction: Option<Direction>,
    spectra: [Vec<Complex>; 2],
}

impl Kernel {
    fn new(size: usize) -> Self {
        Self {
            direction: None,
            spectra: std::array::from_fn(|_| vec![Complex::default(); size]),
        }
    }

    fn load(
        &mut self,
        direction: Direction,
        rate_ratio: f64,
        frames: usize,
        work: &mut usize,
    ) -> Result<(), RenderError> {
        for (ear, spectrum) in self.spectra.iter_mut().enumerate() {
            spend(work, 4 * MEASUREMENT_FRAMES + fft_work(spectrum.len()))?;
            // The measurement angles increase toward the left ear.
            let azimuth = if ear == 0 {
                -direction.azimuth
            } else {
                direction.azimuth
            };
            let impulse = response(azimuth, direction.elevation);
            spectrum.fill(Complex::default());
            if rate_ratio == 1.0 {
                for (value, sample) in spectrum.iter_mut().zip(impulse) {
                    value.re = sample;
                }
            } else {
                let cutoff = rate_ratio.min(1.0);
                let radius = 8.0 / cutoff;
                let taps = ((radius * 2.0).ceil() as usize + 1).min(MEASUREMENT_FRAMES);
                spend(work, frames * taps)?;
                for (index, value) in spectrum[..frames].iter_mut().enumerate() {
                    value.re = resample(&impulse, index as f64 / rate_ratio, radius, cutoff)
                        * (cutoff / rate_ratio);
                }
            }
            transform(spectrum, false);
        }
        self.direction = Some(direction);
        Ok(())
    }
}

fn fft_work(length: usize) -> usize {
    length / 2 * length.ilog2() as usize
}

fn response(azimuth: f64, elevation: f64) -> [f64; MEASUREMENT_FRAMES] {
    let band = (elevation + 45.0) / 15.0;
    let lower = band.floor() as usize;
    let upper = (lower + 1).min(AZIMUTH_COUNTS.len() - 1);
    let mix = band.fract();
    let low = Azimuth::new(lower, azimuth);
    let high = Azimuth::new(upper, azimuth);
    std::array::from_fn(|index| {
        let a = low.sample(index);
        let b = high.sample(index);
        (a + (b - a) * mix) / 32768.0
    })
}

struct Azimuth {
    first: usize,
    second: usize,
    mix: f64,
}

impl Azimuth {
    fn new(band: usize, azimuth: f64) -> Self {
        let count = AZIMUTH_COUNTS[band];
        let row: usize = AZIMUTH_COUNTS[..band].iter().sum();
        let position = azimuth.rem_euclid(360.0) * count as f64 / 360.0;
        let index = position.floor() as usize % count;
        Self {
            first: (row + index) * MEASUREMENT_FRAMES,
            second: (row + (index + 1) % count) * MEASUREMENT_FRAMES,
            mix: position.fract(),
        }
    }

    fn sample(&self, tap: usize) -> f64 {
        let read = |response| {
            let offset = (response + tap) * SAMPLE_BYTES;
            f64::from(i16::from_le_bytes([
                RESPONSES[offset],
                RESPONSES[offset + 1],
            ]))
        };
        let a = read(self.first);
        let b = read(self.second);
        a + (b - a) * self.mix
    }
}

fn resample(impulse: &[f64; MEASUREMENT_FRAMES], position: f64, radius: f64, cutoff: f64) -> f64 {
    let first = (position - radius).ceil().max(0.0) as usize;
    let last = ((position + radius).floor() as usize).min(MEASUREMENT_FRAMES - 1);
    (first..=last)
        .map(|index| {
            let distance = position - index as f64;
            let x = PI * distance * cutoff;
            let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
            let window = 0.5 + 0.5 * (PI * distance / radius).cos();
            impulse[index] * sinc * window
        })
        .sum()
}
