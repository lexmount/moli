use super::{
    Param,
    render::{Block, speaker_mix_routes},
};

#[derive(Clone, Copy)]
struct InputState {
    quantum: usize,
    channels: u8,
    active: bool,
}

impl InputState {
    const SILENCE: Self = Self {
        quantum: usize::MAX,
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
    max_history_quanta: usize,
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
            max_history_quanta: 0,
            minimum_frames: 0.0,
        }
    }

    fn maximum_history_quanta(&self, quantum: usize, rate: f64, feedback: bool) -> usize {
        let maximum = (self.time.max_value() * rate as f32).ceil() as usize;
        // Keep the quantum being written as well as the history its reader can reach.
        maximum.div_ceil(quantum).max(usize::from(feedback)) + 1
    }

    fn history_quanta(
        &self,
        processing: usize,
        quantum: usize,
        rate: f64,
        feedback: bool,
    ) -> usize {
        self.maximum_history_quanta(quantum, rate, feedback)
            .min(processing / quantum)
            .max(self.states.len())
    }

    pub(super) fn history_width(&self) -> usize {
        self.history.len()
    }

    pub(super) fn has_tail(&self, frame: usize) -> bool {
        self.quantum != 0
            && self.states.iter().any(|state| {
                state.active
                    && (frame / self.quantum).saturating_sub(state.quantum)
                        < self.max_history_quanta
            })
    }

    pub(super) fn retained_samples(&self) -> usize {
        self.history.iter().map(Vec::len).sum::<usize>()
            + self.states.len() * size_of::<InputState>().div_ceil(size_of::<f32>())
            + self.positions.len() * 2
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
        let channels = channels.max(self.history_width());
        if self.states.len() != history_quanta {
            let mut history = vec![vec![0.0; history_quanta * quantum]; channels];
            let mut states = vec![InputState::SILENCE; history_quanta];
            for (slot, &state) in self.states.iter().enumerate() {
                if state.quantum == usize::MAX {
                    continue;
                }
                let next_slot = state.quantum % history_quanta;
                let old_offset = slot * quantum;
                let next_offset = next_slot * quantum;
                states[next_slot] = state;
                for (next, old) in history
                    .iter_mut()
                    .zip(&self.history)
                    .take(usize::from(state.channels))
                {
                    next[next_offset..next_offset + quantum]
                        .copy_from_slice(&old[old_offset..old_offset + quantum]);
                }
            }
            self.states = states;
            self.history = history;
        } else {
            self.history
                .resize_with(channels, || vec![0.0; history_quanta * quantum]);
        }
        self.positions.resize(quantum, 0.0);
        self.quantum = quantum;
        self.max_history_quanta = self.maximum_history_quanta(quantum, rate, feedback);
        self.minimum_frames = if feedback { quantum as f64 } else { 0.0 };
    }

    pub(super) fn write(&mut self, start: usize, input: &[Block], active: bool) {
        let quantum = start / self.quantum;
        let slot = quantum % self.states.len();
        self.states[slot] = InputState {
            quantum,
            channels: u8::try_from(input.len()).expect("supported audio channel count"),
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
            channels = channels.max(usize::from(first.channels.max(second.channels)));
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
        let quantum = frame as usize / self.quantum;
        let state = self.states[quantum % self.states.len()];
        if state.quantum == quantum {
            state
        } else {
            InputState::SILENCE
        }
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
        let state = self.state(frame);
        if state.quantum == usize::MAX {
            return;
        }
        let index = frame as usize % self.history[0].len();
        let channels = usize::from(state.channels);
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
