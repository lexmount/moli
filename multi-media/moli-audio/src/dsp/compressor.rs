// The compressor model follows Blink's dynamics_compressor.cc.
// See licenses/Blink-WebAudio.txt for the copyright and license.

use super::Param;

const ENVELOPE_FRAMES: usize = 32;

pub struct Compressor {
    pub(super) parameters: [Param; 5],
    curve: Option<CompressionCurve>,
    detector: f32,
    gain: f32,
    largest_attack_db: f32,
    reduction_db: f32,
    delay: Vec<Vec<f32>>,
    cursor: usize,
}

impl Compressor {
    pub fn new(parameters: [Param; 5]) -> Self {
        Self {
            parameters,
            curve: None,
            detector: 0.0,
            gain: 1.0,
            largest_attack_db: 0.0,
            reduction_db: 0.0,
            delay: Vec::new(),
            cursor: 0,
        }
    }

    pub(super) fn delay_frames(rate: f64) -> usize {
        ((0.006 * rate as f32) as usize).min(1023)
    }

    pub(super) fn reduction(&self) -> f64 {
        f64::from(self.reduction_db)
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        for param in &mut self.parameters {
            param.begin_quantum(frame);
        }
    }

    pub(super) fn parameter_values(&self) -> [f32; 5] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn render(
        &mut self,
        frames: usize,
        buffer: &mut [impl AsRef<[f32]> + AsMut<[f32]>],
        rate: f64,
    ) {
        let delay_frames = Self::delay_frames(rate);
        if self.delay.is_empty() {
            self.delay = (0..buffer.len()).map(|_| vec![0.0; delay_frames]).collect();
        }
        let [threshold, knee, ratio, attack, release] =
            self.parameters.each_ref().map(Param::computed_value);
        let settings = [threshold, knee, ratio];
        if self.curve.is_none_or(|curve| curve.settings != settings) {
            self.curve = Some(CompressionCurve::new(settings));
        }
        let curve = self.curve.expect("compressor curve was prepared");
        let attack_frames = attack.max(0.001) * rate as f32;
        let release_frames = release * rate as f32;
        let detector_release_frames = 0.0025 * rate as f32;
        let meter_release = (1.0 - (-1.0 / (f64::from(0.325_f32) * rate)).exp()) as f32;

        for start in (0..frames).step_by(ENVELOPE_FRAMES) {
            // Warp the target so attack and release slew in the same gain
            // space. The detector follows the undelayed input sample by sample.
            let target = self.detector.asin() / std::f32::consts::FRAC_PI_2;
            let envelope = self.envelope_rate(target, attack_frames, release_frames);
            for frame in start..frames.min(start + ENVELOPE_FRAMES) {
                let peak = buffer.iter().fold(0.0_f32, |peak, channel| {
                    peak.max(channel.as_ref()[frame].abs())
                });
                let attenuation = if peak <= 0.0001 {
                    1.0
                } else {
                    curve.output(peak) / peak
                };
                let detector_step = if attenuation > self.detector {
                    let attenuation_db = (-to_decibels(attenuation)).max(2.0);
                    from_decibels(attenuation_db / detector_release_frames) - 1.0
                } else {
                    1.0
                };
                self.detector =
                    (self.detector + (attenuation - self.detector) * detector_step).min(1.0);

                if envelope < 1.0 {
                    self.gain += (target - self.gain) * envelope;
                } else {
                    self.gain = (self.gain * envelope).min(1.0);
                }
                let gain = f64::from(std::f32::consts::FRAC_PI_2 * self.gain).sin() as f32;
                let gain_db = to_decibels(gain);
                if gain_db < self.reduction_db {
                    self.reduction_db = gain_db;
                } else {
                    self.reduction_db += (gain_db - self.reduction_db) * meter_release;
                }

                let output_gain = curve.makeup * gain;
                for (channel, delay) in buffer.iter_mut().zip(&mut self.delay) {
                    let channel = channel.as_mut();
                    let delayed = std::mem::replace(&mut delay[self.cursor], channel[frame]);
                    channel[frame] = delayed * output_gain;
                }
                self.cursor = (self.cursor + 1) % delay_frames;
            }
        }
    }

    fn envelope_rate(&mut self, target: f32, attack_frames: f32, release_frames: f32) -> f32 {
        let releasing = target > self.gain;
        let mut difference_db = to_decibels(self.gain / target);
        if !difference_db.is_finite() {
            difference_db = if releasing { -1.0 } else { 1.0 };
        }
        if releasing {
            self.largest_attack_db = 0.0;
            let x = 0.25 * (difference_db.clamp(-12.0, 0.0) + 12.0);
            let x2 = x * x;
            let x3 = x2 * x;
            let x4 = x2 * x2;
            // The release gets faster as the attenuation increases. These
            // coefficients are Blink's fit of its four release time fractions.
            let frames = release_frames * 0.09
                + release_frames * 0.005_988_747 * x
                + release_frames * 0.050_409_51 * x2
                + release_frames * 0.012_655_416_5 * x3
                + release_frames * 0.000_946_320_6 * x4;
            from_decibels(5.0 / frames)
        } else {
            self.largest_attack_db = self.largest_attack_db.max(difference_db);
            1.0 - (0.25 / self.largest_attack_db.max(0.5)).powf(1.0 / attack_frames)
        }
    }
}

#[derive(Clone, Copy)]
struct CompressionCurve {
    settings: [f32; 3],
    threshold: f32,
    knee_end: f32,
    knee_end_db: f32,
    knee_output_db: f32,
    knee_shape: f32,
    slope: f32,
    makeup: f32,
}

impl CompressionCurve {
    fn new(settings: [f32; 3]) -> Self {
        let [threshold_db, knee, ratio] = settings;
        let threshold = from_decibels(threshold_db);
        let slope = ratio.recip();
        let knee_end_db = threshold_db + knee;
        let knee_end = from_decibels(knee_end_db);
        let next = (f64::from(knee_end) * 1.001) as f32;
        let delta_db = to_decibels(next) - knee_end_db;
        let mut min_shape = 0.1_f32;
        let mut max_shape = 10_000.0_f32;
        let mut knee_shape = 5.0;
        // Match the knee's slope in dB to the ratio segment at its upper end.
        for _ in 0..15 {
            let first_db = to_decibels(knee_output(knee_end, threshold, knee_shape));
            let next_db = to_decibels(knee_output(next, threshold, knee_shape));
            if (next_db - first_db) / delta_db < slope {
                max_shape = knee_shape;
            } else {
                min_shape = knee_shape;
            }
            knee_shape = (min_shape * max_shape).sqrt();
        }
        let mut curve = Self {
            settings,
            threshold,
            knee_end,
            knee_end_db,
            knee_output_db: to_decibels(knee_output(knee_end, threshold, knee_shape)),
            knee_shape,
            slope,
            makeup: 1.0,
        };
        curve.makeup = curve.output(1.0).recip().powf(0.6);
        curve
    }

    fn output(self, input: f32) -> f32 {
        if input < self.knee_end {
            knee_output(input, self.threshold, self.knee_shape)
        } else {
            from_decibels(
                self.knee_output_db + self.slope * (to_decibels(input) - self.knee_end_db),
            )
        }
    }
}

fn knee_output(input: f32, threshold: f32, shape: f32) -> f32 {
    if input < threshold {
        input
    } else {
        threshold + (1.0 - f64::from(-shape * (input - threshold)).exp() as f32) / shape
    }
}

fn from_decibels(value: f32) -> f32 {
    10.0_f32.powf(0.05 * value)
}

fn to_decibels(value: f32) -> f32 {
    20.0 * value.log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_audio_compressor_delays_output_and_applies_a_linked_envelope() {
        const RATE: f64 = 8000.0;
        const BLOCK: usize = 128;
        let controls = [-12.0, 0.0, 4.0, 0.01, 0.02].map(|value| Param::constant(value, true));
        let mut compressor = Compressor::new(controls);
        let mut buffer = [[1.0; BLOCK], [0.5; BLOCK]];
        compressor.begin_quantum(0);
        compressor.render(BLOCK, &mut buffer, RATE);
        assert!(buffer[0][..48].iter().all(|sample| *sample == 0.0));
        // Chrome 158, 8 kHz, stereo step with the controls above.
        assert!((buffer[0][48] - 1.013_834_4).abs() < 0.0001);
        assert!(buffer[0][48] > buffer[0][127]);
        assert!(
            buffer[0]
                .iter()
                .zip(buffer[1])
                .all(|(left, right)| *left * 0.5 == right)
        );
        let initial_reduction = compressor.reduction();
        for block in 1..8 {
            buffer = [[1.0; BLOCK], [0.5; BLOCK]];
            compressor.begin_quantum(block * BLOCK);
            compressor.render(BLOCK, &mut buffer, RATE);
        }
        assert!(compressor.reduction() < initial_reduction);
        assert!((compressor.reduction() + 9.0).abs() < 0.02);
        buffer = [[0.1; BLOCK], [0.05; BLOCK]];
        compressor.begin_quantum(8 * BLOCK);
        compressor.render(BLOCK, &mut buffer, RATE);
        assert!(compressor.reduction() > -9.0 && compressor.reduction() < 0.0);
        assert!(buffer[0][47] > buffer[0][48]);
        for block in 9..16 {
            buffer = [[0.1; BLOCK], [0.05; BLOCK]];
            compressor.begin_quantum(block * BLOCK);
            compressor.render(BLOCK, &mut buffer, RATE);
        }
        // Audio has recovered by this point. The reduction meter releases
        // separately and still tracks the preceding compression.
        assert!((buffer[0][127] - 0.186_208_72).abs() < 0.0001);
        assert!((compressor.reduction() + 6.336_349_5).abs() < 0.002);
    }
}
