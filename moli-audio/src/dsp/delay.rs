use super::{
    Param,
    render::{Block, speaker_mix_routes},
};

#[derive(Clone, Copy)]
struct InputState {
    channels: usize,
    active: bool,
}

impl InputState {
    const SILENCE: Self = Self {
        channels: 1,
        active: false,
    };
}

pub struct Delay {
    pub(super) time: Param,
    history: Vec<Block>,
    states: Vec<InputState>,
    positions: Vec<f64>,
    quantum: usize,
    minimum_frames: f64,
}

impl Delay {
    pub fn new(time: Param) -> Self {
        Self {
            time,
            history: Vec::new(),
            states: Vec::new(),
            positions: Vec::new(),
            quantum: 0,
            minimum_frames: 0.0,
        }
    }

    fn history_quanta(
        &self,
        processing: usize,
        quantum: usize,
        rate: f64,
        feedback: bool,
    ) -> usize {
        let maximum = (self.time.max_value() * rate as f32).ceil() as usize;
        let delay_quanta = maximum.div_ceil(quantum).max(usize::from(feedback));
        // Keep the quantum being written as well as the history its reader can reach.
        (delay_quanta + 1).min(processing / quantum)
    }

    pub(super) fn storage_samples(
        &self,
        channels: usize,
        processing: usize,
        quantum: usize,
        rate: f64,
        feedback: bool,
    ) -> usize {
        let history_quanta = self.history_quanta(processing, quantum, rate, feedback);
        let state_samples = size_of::<InputState>().div_ceil(size_of::<f32>());
        history_quanta
            .saturating_mul(channels * quantum + state_samples)
            .saturating_add(quantum * 2)
    }

    pub(super) fn prepare(
        &mut self,
        channels: usize,
        processing: usize,
        quantum: usize,
        rate: f64,
        feedback: bool,
    ) {
        let history_quanta = self.history_quanta(processing, quantum, rate, feedback);
        self.history = vec![vec![0.0; history_quanta * quantum]; channels];
        self.states = vec![InputState::SILENCE; history_quanta];
        self.positions = vec![0.0; quantum];
        self.quantum = quantum;
        self.minimum_frames = if feedback { quantum as f64 } else { 0.0 };
    }

    pub(super) fn write(&mut self, start: usize, input: &[Block], active: bool) {
        let slot = (start / self.quantum) % self.states.len();
        self.states[slot] = InputState {
            channels: input.len(),
            active,
        };
        let offset = slot * self.quantum;
        for (history, channel) in self.history.iter_mut().zip(input) {
            history[offset..offset + self.quantum].copy_from_slice(channel);
        }
    }

    pub(super) fn read(
        &mut self,
        start: usize,
        output: &mut [Block],
        rate: f64,
        speakers: bool,
    ) -> (usize, bool) {
        let mut channels = 1;
        let mut active = false;
        self.time.begin_quantum(start);
        for offset in 0..self.quantum {
            let frame = start + offset;
            let delay = f64::from(self.time.at(frame) * rate as f32).max(self.minimum_frames);
            let position = frame as f64 - delay;
            self.positions[offset] = position;
            // Both sampled frames contribute to the width of the output quantum.
            let first = self.state(position.floor() as i64);
            let second = self.state(position.ceil() as i64);
            channels = channels.max(first.channels).max(second.channels);
            active |= first.active || second.active;
        }
        let output = &mut output[..channels];
        for channel in &mut *output {
            channel.fill(0.0);
        }
        for (offset, &position) in self.positions.iter().enumerate() {
            let base = position.floor();
            let fraction = (position - base) as f32;
            self.add_sample(base as i64, 1.0 - fraction, output, offset, speakers);
            if fraction > 0.0 {
                self.add_sample(base as i64 + 1, fraction, output, offset, speakers);
            }
        }
        (channels, active)
    }

    fn state(&self, frame: i64) -> InputState {
        if frame < 0 {
            return InputState::SILENCE;
        }
        self.states[(frame as usize / self.quantum) % self.states.len()]
    }

    fn add_sample(
        &self,
        frame: i64,
        weight: f32,
        output: &mut [Block],
        offset: usize,
        speakers: bool,
    ) {
        if frame < 0 || weight == 0.0 {
            return;
        }
        let index = frame as usize % self.history[0].len();
        let channels = self.state(frame).channels;
        if let Some(routes) = speaker_mix_routes(speakers, channels, output.len()) {
            for &(source, destination, gain) in routes {
                output[destination][offset] += self.history[source][index] * (gain * weight);
            }
        } else {
            for (history, channel) in self.history[..channels].iter().zip(output) {
                channel[offset] += history[index] * weight;
            }
        }
    }
}
