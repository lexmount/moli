use super::{
    filter_channels::{FilterChannels, History},
    render::Block,
};

pub const MAX_COEFFICIENTS: usize = 20;
const MAX_HISTORY: usize = MAX_COEFFICIENTS - 1;

pub(super) type IirState = FilterChannels<MAX_HISTORY>;

pub struct IirFilter {
    feedforward: Vec<Tap>,
    feedback: Vec<Tap>,
    input_history: usize,
    output_history: usize,
    pub(super) state: IirState,
}

impl IirFilter {
    pub fn new(feedforward: &[f64], feedback: &[f64]) -> Self {
        let a0 = feedback[0];
        let feedforward = normalized_taps(feedforward.iter().copied().enumerate(), a0);
        let feedback = normalized_taps(feedback.iter().copied().enumerate().skip(1), a0);
        let input_history = feedforward.last().map_or(0, |tap| tap.delay);
        let output_history = feedback.last().map_or(0, |tap| tap.delay);
        // Do not discard an input sample before a later tap has read it. An
        // output history rounded to zero stays inaudible with zero input if
        // the recurrence cannot amplify past samples.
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
            state: FilterChannels::new(0.0, output_floor),
        }
    }

    pub(super) fn work_per_channel(&self) -> usize {
        // Both running and decaying histories can require a dot product and
        // an update on each sample while the input width is shrinking.
        2 * (self.feedforward.len()
            + self.feedback.len()
            + self.input_history
            + self.output_history)
    }

    pub(super) fn render(&mut self, frames: usize, speakers: bool, output: &mut [Block]) {
        let Self {
            feedforward,
            feedback,
            input_history,
            output_history,
            state,
        } = self;
        state.render(
            0..frames,
            speakers,
            output,
            // A delayed tap or feedback can still produce samples on silent input.
            |history| {
                history.input[..*input_history].iter().all(|&x| x == 0.0)
                    && history.output[..*output_history].iter().all(|&y| y == 0.0)
            },
            |history: &mut History<MAX_HISTORY>, input| {
                let forward: f64 = feedforward
                    .iter()
                    .map(|tap| {
                        let sample = if tap.delay == 0 {
                            input
                        } else {
                            history.input[tap.delay - 1]
                        };
                        tap.coefficient.apply(sample)
                    })
                    .sum();
                let back: f64 = feedback
                    .iter()
                    .map(|tap| tap.coefficient.apply(history.output[tap.delay - 1]))
                    .sum();
                let output = forward - back;
                push_sample(&mut history.input[..*input_history], input);
                push_sample(&mut history.output[..*output_history], output);
                output
            },
        );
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

    fn magnitude(&self) -> f64 {
        match *self {
            Self::Normalized(value) => value.abs(),
            // Conservatively retain feedback when normalization overflowed
            // or underflowed before it was applied to the signal.
            Self::Ratio { .. } => f64::INFINITY,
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
    fn delayed_input_and_feedback_survive_a_block_boundary_per_channel() {
        let mut filter = IirFilter::new(&[1.0, 0.0, 0.25], &[1.0, -0.5]);
        let mut data = vec![vec![0.0; 128]; 2];
        filter.state.set_input_channels(data.len(), true);
        let last = data[0].len() - 1;
        data[0][last] = 1.0;
        filter.render(last + 1, true, &mut data);
        assert_eq!(data[0][last], 1.0);
        data[0].fill(0.0);
        data[1][0] = -1.0;
        filter.render(3, true, &mut data);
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
        let mut data = [vec![0.0; 128], vec![0.0; 128]];
        data[0][0] = 1.0;
        data[1][3] = 7.0;
        filter.state.set_input_channels(data.len(), true);
        for expected in [0.0, 0.0, 1.0, 0.5, 0.25] {
            filter.render(1, true, &mut data);
            assert_eq!(data[0][0], expected);
            assert_eq!(data[1][0], 0.0);
            assert_eq!(data[1][3], 7.0);
            data[0][0] = 0.0;
        }
        let mut fir = IirFilter::new(&[1.0, -1.0], &[1.0]);
        fir.state.set_input_channels(data.len(), true);
        data[0][0] = 1.0;
        fir.render(3, true, &mut data);
        assert_eq!(&data[0][..3], &[1.0, -1.0, 0.0]);
        data[0].fill(0.0);
        fir.render(3, true, &mut data);
        assert_eq!(&data[0][..3], &[0.0; 3]);
        assert_eq!(data[1][3], 7.0);
    }
}
