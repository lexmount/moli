//! Fractional, automated delay in feed-forward offline audio graphs.

use super::{Param, render::Block};

pub struct Delay {
    time: Param,
    history: Vec<Vec<f32>>,
    history_frames: usize,
}

impl Delay {
    pub fn new(time: Param) -> Self {
        Self {
            time,
            history: Vec::new(),
            history_frames: 0,
        }
    }

    pub(super) fn prepare(
        &mut self,
        channels: usize,
        processing_frames: usize,
        rate: f64,
    ) -> usize {
        let max_frames = (self.time.max_value() * rate).ceil() as usize;
        self.history_frames = max_frames.saturating_add(1).min(processing_frames);
        self.history_frames.saturating_mul(channels)
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        self.time.begin_quantum(frame);
    }

    pub(super) fn current_time(&self) -> f32 {
        self.time.current_value()
    }

    pub(super) fn render(&mut self, start: usize, end: usize, rate: f64, buffer: &mut [Block]) {
        if self.history.is_empty() {
            self.history = vec![vec![0.0; self.history_frames]; buffer.len()];
        }
        let mut frame = start;
        while frame < end {
            let delay = f64::from(self.time.at(frame)) * rate;
            let whole_frames = delay as usize;
            let fraction = (delay - whole_frames as f64) as f32;
            let span_end = self.time.next_change().unwrap_or(end).min(end);
            for (history, channel) in self.history.iter_mut().zip(&mut *buffer) {
                for (offset, sample) in channel[frame - start..span_end - start]
                    .iter_mut()
                    .enumerate()
                {
                    let frame = frame + offset;
                    history[frame % self.history_frames] = *sample;
                    let Some(newer) = frame.checked_sub(whole_frames) else {
                        *sample = 0.0;
                        continue;
                    };
                    let value = history[newer % self.history_frames];
                    *sample = if fraction == 0.0 {
                        value
                    } else {
                        let older = newer
                            .checked_sub(1)
                            .map_or(0.0, |index| history[index % self.history_frames]);
                        value * (1.0 - fraction) + older * fraction
                    };
                }
            }
            frame = span_end;
        }
    }
}
