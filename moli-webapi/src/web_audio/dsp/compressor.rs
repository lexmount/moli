use super::Param;

pub(in crate::web_audio) struct Compressor {
    threshold: Param,
    knee: Param,
    ratio: Param,
    attack: Param,
    release: Param,
    gain_db: f64,
    delay: Vec<Vec<f32>>,
    cursor: usize,
}

impl Compressor {
    pub(in crate::web_audio) fn new([threshold, knee, ratio, attack, release]: [Param; 5]) -> Self {
        Self {
            threshold,
            knee,
            ratio,
            attack,
            release,
            gain_db: 0.0,
            delay: Vec::new(),
            cursor: 0,
        }
    }

    pub(super) fn delay_frames(rate: f64) -> usize {
        (0.006 * rate) as usize
    }

    pub(super) fn reduction(&self) -> f64 {
        self.gain_db
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        for param in [
            &mut self.threshold,
            &mut self.knee,
            &mut self.ratio,
            &mut self.attack,
            &mut self.release,
        ] {
            param.begin_quantum(frame);
        }
    }

    pub(super) fn parameter_values(&self) -> [f32; 5] {
        [
            &self.threshold,
            &self.knee,
            &self.ratio,
            &self.attack,
            &self.release,
        ]
        .map(Param::current_value)
    }

    pub(super) fn render<const BLOCK: usize>(
        &mut self,
        frames: usize,
        buffer: &mut [[f32; BLOCK]],
        rate: f64,
    ) {
        let delay_frames = Self::delay_frames(rate);
        if self.delay.is_empty() {
            self.delay = (0..buffer.len()).map(|_| vec![0.0; delay_frames]).collect();
        }
        let [threshold, knee, ratio, attack, release] = self.parameter_values().map(f64::from);
        let slope = 1.0 / ratio - 1.0;
        let attack = envelope_step(attack, rate);
        let release = envelope_step(release, rate);
        let makeup_db = -0.6 * compression_db(0.0, threshold, knee, slope);
        for frame in 0..frames {
            let peak = buffer
                .iter()
                .fold(0.0_f32, |peak, channel| peak.max(channel[frame].abs()));
            let target = compression_db(20.0 * f64::from(peak).log10(), threshold, knee, slope);
            let step = if target < self.gain_db {
                attack
            } else {
                release
            };
            self.gain_db += (target - self.gain_db) * step;
            let gain = 10.0_f64.powf((self.gain_db + makeup_db) / 20.0) as f32;
            for (channel, delay) in buffer.iter_mut().zip(&mut self.delay) {
                let delayed = std::mem::replace(&mut delay[self.cursor], channel[frame]);
                channel[frame] = delayed * gain;
            }
            self.cursor = (self.cursor + 1) % delay_frames;
        }
    }
}

fn envelope_step(seconds: f64, rate: f64) -> f64 {
    if seconds == 0.0 {
        1.0
    } else {
        -(-1.0 / (seconds * rate)).exp_m1()
    }
}

fn compression_db(input: f64, threshold: f64, knee: f64, slope: f64) -> f64 {
    let above = input - threshold;
    if above <= 0.0 {
        0.0
    } else if above < knee {
        // Match the slopes of both segments with a quadratic in dB.
        slope * above * above / (2.0 * knee)
    } else {
        slope * (above - knee / 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_audio_compressor_delays_output_and_applies_a_linked_envelope() {
        const RATE: f64 = 8000.0;
        const BLOCK: usize = 128;
        let controls = [-12.0, 0.0, 4.0, 0.01, 0.02].map(|value| Param::new(value, vec![], true));
        let mut compressor = Compressor::new(controls);
        let mut buffer = [[1.0; BLOCK], [0.5; BLOCK]];
        compressor.begin_quantum(0);
        compressor.render(BLOCK, &mut buffer, RATE);
        assert!(buffer[0][..48].iter().all(|sample| *sample == 0.0));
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
        assert!(compressor.reduction().abs() < 0.02);
    }
}
