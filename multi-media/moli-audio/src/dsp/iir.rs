use super::render::Block;

pub const MAX_COEFFICIENTS: usize = 20;
const MAX_HISTORY: usize = MAX_COEFFICIENTS - 1;

type History = super::filter_channels::History<MAX_HISTORY>;

pub struct IirFilter {
    feedforward: Vec<Tap>,
    feedback: Vec<Tap>,
    input_history: usize,
    output_history: usize,
    output_floor: f64,
    histories: Vec<History>,
}

impl IirFilter {
    pub fn new(feedforward: &[f64], feedback: &[f64]) -> Self {
        let a0 = feedback[0];
        let feedforward = normalized_taps(feedforward.iter().copied().enumerate(), a0);
        let feedback = normalized_taps(feedback.iter().copied().enumerate().skip(1), a0);
        let input_history = feedforward.last().map_or(0, |tap| tap.delay);
        let output_history = feedback.last().map_or(0, |tap| tap.delay);
        // With no new input, the largest absolute output cannot grow if
        // the sum of absolute feedback coefficients is at most one.
        let feedback_gain: f64 = feedback.iter().map(|tap| tap.coefficient.magnitude()).sum();
        let output_floor = if feedback_gain <= 1.0 {
            f64::from(f32::from_bits(1)) / 2.0
        } else {
            0.0
        };
        Self {
            feedforward,
            feedback,
            input_history,
            output_history,
            output_floor,
            histories: Vec::new(),
        }
    }

    pub(super) fn storage_samples(channels: usize) -> usize {
        channels * size_of::<History>() / size_of::<f32>()
    }

    pub(super) fn work_per_channel(&self) -> usize {
        self.feedforward.len() + self.feedback.len() + self.input_history + self.output_history
    }

    pub(super) fn render(&mut self, frames: usize, output: &mut [Block]) {
        self.histories.resize(output.len(), History::default());
        for (history, channel) in self.histories.iter_mut().zip(output) {
            // Input silence alone is insufficient. A delayed tap may still
            // produce output, and a feedback path can ring for many blocks.
            if history.input[..self.input_history]
                .iter()
                .all(|&x| x == 0.0)
                && history.output[..self.output_history]
                    .iter()
                    .all(|&y| y.abs() <= self.output_floor)
                && channel[..frames].iter().all(|&x| x == 0.0)
            {
                history.output[..self.output_history].fill(0.0);
                continue;
            }
            for sample in &mut channel[..frames] {
                let input = f64::from(*sample);
                let forward: f64 = self
                    .feedforward
                    .iter()
                    .map(|tap| {
                        let delayed = if tap.delay == 0 {
                            input
                        } else {
                            history.input[tap.delay - 1]
                        };
                        tap.coefficient.apply(delayed)
                    })
                    .sum();
                let back: f64 = self
                    .feedback
                    .iter()
                    .map(|tap| tap.coefficient.apply(history.output[tap.delay - 1]))
                    .sum();
                let output = forward - back;
                push_sample(&mut history.input[..self.input_history], input);
                push_sample(&mut history.output[..self.output_history], output);
                *sample = output as f32;
            }
        }
    }
}

fn push_sample(history: &mut [f64], sample: f64) {
    let len = history.len();
    if len != 0 {
        history.copy_within(..len - 1, 1);
        history[0] = sample;
    }
}

struct Tap {
    delay: usize,
    coefficient: Coefficient,
}

fn normalized_taps(entries: impl Iterator<Item = (usize, f64)>, a0: f64) -> Vec<Tap> {
    entries
        .filter(|&(_, coefficient)| coefficient != 0.0)
        .map(|(delay, numerator)| {
            let normalized = numerator / a0;
            let coefficient = if normalized.is_finite() && normalized != 0.0 {
                Coefficient::Normalized(normalized)
            } else {
                Coefficient::Ratio {
                    numerator,
                    denominator: a0,
                }
            };
            Tap { delay, coefficient }
        })
        .collect()
}

enum Coefficient {
    Normalized(f64),
    Ratio { numerator: f64, denominator: f64 },
}

impl Coefficient {
    fn magnitude(&self) -> f64 {
        match *self {
            Self::Normalized(value) => value.abs(),
            // Conservatively retain feedback when normalization overflowed
            // or underflowed before it was applied to the signal.
            Self::Ratio { .. } => f64::INFINITY,
        }
    }

    fn apply(&self, sample: f64) -> f64 {
        match *self {
            Self::Normalized(value) => value * sample,
            Self::Ratio {
                numerator,
                denominator,
            } => {
                // A finite coefficient ratio can overflow or underflow a
                // double even though its product with this sample fits.
                let product = numerator * sample;
                if sample == 0.0 || product.is_normal() || !sample.is_finite() {
                    product / denominator
                } else {
                    (sample / denominator) * numerator
                }
            }
        }
    }
}

// Scaling each polynomial avoids overflowing sums of valid finite doubles;
// coefficients stay immutable and keep double precision, including tiny a0.
fn polynomial(coefficients: &[f64], z: (f64, f64)) -> ((f64, f64), f64) {
    let scale = coefficients
        .iter()
        .fold(0.0_f64, |scale, value| scale.max(value.abs()));
    let value = coefficients
        .iter()
        .rev()
        .fold((0.0, 0.0), |(real, imag), coefficient| {
            (
                real * z.0 - imag * z.1 + coefficient / scale,
                real * z.1 + imag * z.0,
            )
        });
    (value, scale)
}

pub fn frequency_response(
    feedforward: &[f64],
    feedback: &[f64],
    frequency: f64,
    sample_rate: f64,
) -> (f32, f32) {
    if !(0.0..=sample_rate / 2.0).contains(&frequency) {
        return (f32::NAN, f32::NAN);
    }
    let omega = -std::f64::consts::TAU * frequency / sample_rate;
    let z = (omega.cos(), omega.sin());
    let ((nr, ni), ns) = polynomial(feedforward, z);
    let ((dr, di), ds) = polynomial(feedback, z);
    let numerator = nr.hypot(ni);
    let denominator = dr.hypot(di);
    if denominator == 0.0 {
        return ((numerator / denominator) as f32, f32::NAN);
    }
    let mut magnitude = (numerator / denominator) * (ns / ds);
    if numerator > 0.0 && (!magnitude.is_finite() || magnitude == 0.0) {
        magnitude = (numerator.ln() - denominator.ln() + ns.ln() - ds.ln()).exp();
    }
    let dr = dr / denominator;
    let di = di / denominator;
    let phase = (ni * dr - nr * di).atan2(nr * dr + ni * di);
    (magnitude as f32, phase as f32)
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn only_nonamplifying_iir_feedback_can_retire_a_sub_pcm_tail() {
        let minimum = f32::from_bits(1);
        let mut filter = IirFilter::new(&[1.0], &[1.0, -0.5]);
        let mut block = [[0.0; 128]];
        block[0][0] = minimum;
        filter.render(2, &mut block);
        assert!(filter.histories[0].output[0] > 0.0);
        block[0].fill(0.0);
        filter.render(1, &mut block);
        assert_eq!(filter.histories[0].output[0], 0.0);

        let mut growing = IirFilter::new(&[0.25], &[1.0, -2.0]);
        block[0][0] = minimum;
        growing.render(1, &mut block);
        assert_eq!(block[0][0], 0.0);
        growing.render(2, &mut block);
        assert_eq!(block[0][1], minimum);
        let extreme = IirFilter::new(&[1.0], &[f64::MIN_POSITIVE, f64::MAX]);
        assert_eq!(extreme.output_floor, 0.0);
    }

    #[test]
    fn delayed_input_and_feedback_survive_a_block_boundary_per_channel() {
        let mut filter = IirFilter::new(&[1.0, 0.0, 0.25], &[1.0, -0.5]);
        let mut data = [[0.0; 128]; 2];
        let last = data[0].len() - 1;
        data[0][last] = 1.0;
        filter.render(last + 1, &mut data);
        assert_eq!(data[0][last], 1.0);
        data[0].fill(0.0);
        data[1][0] = -1.0;
        filter.render(3, &mut data);
        assert_eq!(&data[0][..3], &[0.5, 0.5, 0.25]);
        assert_eq!(&data[1][..3], &[-1.0, -0.5, -0.5]);
    }
}

#[cfg(test)]
mod silence_tests {
    use super::*;
    #[test]
    fn silent_iir_blocks_preserve_pending_taps_and_feedback() {
        let mut filter = IirFilter::new(&[0.0, 0.0, 1.0], &[1.0, -0.5]);
        let mut data = [[0.0; 128]; 2];
        data[0][0] = 1.0;
        data[1][3] = 7.0;
        for expected in [0.0, 0.0, 1.0, 0.5, 0.25] {
            filter.render(1, &mut data);
            assert_eq!(data[0][0], expected);
            assert_eq!(data[1][0], 0.0);
            assert_eq!(data[1][3], 7.0);
            data[0][0] = 0.0;
        }
        let mut fir = IirFilter::new(&[1.0, -1.0], &[1.0]);
        data[0][0] = 1.0;
        fir.render(3, &mut data);
        assert_eq!(&data[0][..3], &[1.0, -1.0, 0.0]);
        data[0].fill(0.0);
        fir.render(3, &mut data);
        assert_eq!(&data[0][..3], &[0.0; 3]);
        assert_eq!(data[1][3], 7.0);
    }
}
