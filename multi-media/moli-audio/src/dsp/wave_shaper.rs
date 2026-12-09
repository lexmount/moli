use super::render::Block;
use std::{f64::consts::PI, sync::LazyLock};

const RADIUS: usize = 12;
const INPUT_TAPS: usize = 2 * RADIUS + 1;
const MAX_OUTPUT_TAPS: usize = 2 * RADIUS * 4 + 1;
// The interpolation and decimation kernels each span two radii at base rate.
const TAIL_FRAMES: usize = 4 * RADIUS;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Oversampling {
    None,
    Twice,
    FourTimes,
}

impl Oversampling {
    fn kernel(self) -> Option<&'static Kernel> {
        static TWICE: LazyLock<Kernel> = LazyLock::new(|| Kernel::new(2));
        static FOUR_TIMES: LazyLock<Kernel> = LazyLock::new(|| Kernel::new(4));
        match self {
            Self::None => None,
            Self::Twice => Some(&TWICE),
            Self::FourTimes => Some(&FOUR_TIMES),
        }
    }
}

pub struct WaveShaper {
    curve: Option<Box<[f32]>>,
    zero_output: f64,
    pub(super) state: WaveShaperState,
}

impl WaveShaper {
    pub fn new(curve: Option<Box<[f32]>>, oversampling: Oversampling) -> Self {
        let zero_output = curve.as_deref().map_or(0.0, |curve| shape(curve, 0.0));
        Self {
            curve,
            zero_output,
            state: WaveShaperState {
                oversampling,
                channels: Vec::new(),
            },
        }
    }

    pub(super) fn generates_signal(&self) -> bool {
        self.zero_output != 0.0 || self.tail_width() != 0
    }

    pub(super) fn tail_width(&self) -> usize {
        self.state
            .channels
            .iter()
            .rposition(|channel| channel.tail != 0)
            .map_or(0, |index| index + 1)
    }

    pub(super) fn restore(&mut self, state: WaveShaperState) {
        if self.curve.is_some() && self.state.oversampling == state.oversampling {
            self.state = state;
        }
    }

    pub(super) fn storage_samples(&self, width: usize) -> usize {
        self.curve
            .as_ref()
            .map_or(0, |curve| curve.len() + self.state.storage_samples(width))
    }

    pub(super) fn work_per_channel(&self) -> usize {
        if self.curve.is_none() {
            return 0;
        }
        self.state.oversampling.kernel().map_or(1, |kernel| {
            kernel.interpolation.len() * INPUT_TAPS
                + kernel.decimation.len()
                + kernel.interpolation.len()
                + 1
        })
    }

    pub(super) fn render(&mut self, frames: usize, input_width: usize, output: &mut [Block]) {
        let Some(curve) = self.curve.as_deref() else {
            return;
        };
        let Some(kernel) = self.state.oversampling.kernel() else {
            for channel in output {
                for sample in &mut channel[..frames] {
                    *sample = shape(curve, f64::from(*sample)) as f32;
                }
            }
            return;
        };
        let channels = &mut self.state.channels;
        channels.reserve_exact(output.len().saturating_sub(channels.len()));
        channels.resize_with(output.len(), || OversampledChannel::new(self.zero_output));
        for (index, (state, channel)) in channels.iter_mut().zip(output).enumerate() {
            // Wider, retired channels may still ring. Their DC contribution
            // ends when their input channel is removed.
            let has_input_channel = index < input_width;
            // A zero input can still carry the previous block's filter tail.
            // Only a drained channel has a constant response to silence.
            if state.tail == 0 && channel[..frames].iter().all(|&sample| sample == 0.0) {
                channel[..frames].fill(if has_input_channel {
                    self.zero_output as f32
                } else {
                    0.0
                });
                continue;
            }
            for sample in &mut channel[..frames] {
                let input = f64::from(*sample);
                *sample =
                    state.process(kernel, curve, input, self.zero_output, has_input_channel) as f32;
            }
        }
    }
}

pub(super) struct WaveShaperState {
    oversampling: Oversampling,
    channels: Vec<OversampledChannel>,
}

impl WaveShaperState {
    pub(super) fn storage_samples(&self, width: usize) -> usize {
        if self.oversampling == Oversampling::None {
            return 0;
        }
        width.max(self.channels.capacity()) * size_of::<OversampledChannel>() / size_of::<f32>()
    }
}

fn shape(curve: &[f32], input: f64) -> f64 {
    if input.is_nan() {
        return input;
    }
    let position = 0.5 * (input.clamp(-1.0, 1.0) + 1.0) * (curve.len() - 1) as f64;
    let index = position as usize;
    let fraction = position - index as f64;
    let lower = f64::from(curve[index]);
    if fraction == 0.0 {
        lower
    } else {
        (1.0 - fraction) * lower + fraction * f64::from(curve[index + 1])
    }
}

struct Kernel {
    interpolation: Vec<[f64; INPUT_TAPS]>,
    decimation: Vec<f64>,
}

impl Kernel {
    fn new(factor: usize) -> Self {
        let interpolation: Vec<_> = (1..factor)
            .map(|phase| {
                // Blackman-windowed sinc at the fractional sample positions.
                let shift = phase as f64 / factor as f64;
                let mut weights = std::array::from_fn(|tap| {
                    let offset = tap as f64 + shift - RADIUS as f64;
                    if offset.abs() >= RADIUS as f64 {
                        return 0.0;
                    }
                    let angle = PI * offset / RADIUS as f64;
                    let window = 0.42 + 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos();
                    (PI * offset).sin() / (PI * offset) * window
                });
                let sum: f64 = weights.iter().sum();
                for weight in &mut weights {
                    *weight /= sum;
                }
                weights
            })
            .collect();
        let mut decimation = vec![0.0; 2 * RADIUS * factor + 1];
        decimation[RADIUS * factor] = 1.0 / factor as f64;
        for (phase, weights) in interpolation.iter().enumerate() {
            for (tap, weight) in decimation
                .iter_mut()
                .skip(phase + 1)
                .step_by(factor)
                .zip(weights)
            {
                *tap = weight / factor as f64;
            }
        }
        Self {
            interpolation,
            decimation,
        }
    }
}

struct OversampledChannel {
    input: History<INPUT_TAPS>,
    shaped: History<MAX_OUTPUT_TAPS>,
    tail: usize,
}

impl OversampledChannel {
    fn new(zero_output: f64) -> Self {
        Self {
            input: History::filled(0.0),
            shaped: History::filled(zero_output),
            tail: 0,
        }
    }

    fn process(
        &mut self,
        kernel: &Kernel,
        curve: &[f32],
        input: f64,
        zero: f64,
        has_input_channel: bool,
    ) -> f64 {
        if input != 0.0 {
            self.tail = TAIL_FRAMES;
        } else if self.tail != 0 {
            self.tail -= 1;
        } else {
            return if has_input_channel { zero } else { 0.0 };
        }

        self.input.push(input);
        // The integer interpolation phase is an exact delayed input sample.
        self.shaped.push(shape(curve, self.input.read(RADIUS)));
        let output = self.shaped.convolve(&kernel.decimation);
        for weights in &kernel.interpolation {
            let sample = self.input.convolve(weights);
            self.shaped.push(shape(curve, sample));
        }
        if !has_input_channel && zero.is_finite() {
            output - zero
        } else {
            output
        }
    }
}

struct History<const N: usize> {
    samples: [f64; N],
    newest: usize,
}

impl<const N: usize> History<N> {
    fn filled(value: f64) -> Self {
        Self {
            samples: [value; N],
            newest: 0,
        }
    }

    fn push(&mut self, value: f64) {
        self.newest = (self.newest + N - 1) % N;
        self.samples[self.newest] = value;
    }

    fn read(&self, delay: usize) -> f64 {
        self.samples[(self.newest + delay) % N]
    }

    fn convolve(&self, weights: &[f64]) -> f64 {
        let (older, newer) = self.samples.split_at(self.newest);
        newer
            .iter()
            .chain(older)
            .zip(weights)
            .filter(|&(_, weight)| *weight != 0.0)
            .map(|(sample, weight)| sample * weight)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_wave_shaper_preserves_a_tail_then_returns_to_its_dc_response() {
        for factor in [Oversampling::Twice, Oversampling::FourTimes] {
            let mut shaper = WaveShaper::new(Some(Box::new([-0.5, 0.25, 1.0])), factor);
            let mut channels = vec![vec![0.0; 128]; 2];
            channels[0][64] = 42.0;
            shaper.render(64, 1, &mut channels);
            assert_eq!(&channels[0][..64], &[0.25; 64]);
            assert_eq!(&channels[1][..64], &[0.0; 64]);
            assert_eq!(channels[0][64], 42.0);
            channels[0].fill(0.0);
            channels[0][63] = 1.0;
            shaper.render(64, 1, &mut channels);
            channels[0].fill(0.0);
            shaper.render(64, 1, &mut channels);
            assert!(
                channels[0][..TAIL_FRAMES]
                    .iter()
                    .any(|&v| (v - 0.25).abs() > 0.05)
            );
            assert_eq!(&channels[0][TAIL_FRAMES..64], &[0.25; 64 - TAIL_FRAMES]);
            channels[0].fill(0.0);
            shaper.render(64, 0, &mut channels);
            assert_eq!(&channels[0][..64], &[0.0; 64]);
        }
    }
}
