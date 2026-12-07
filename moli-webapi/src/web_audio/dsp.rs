//! Offline signal processing. The host snapshots nodes and controls before
//! rendering, and publishes output only after the graph has completed.

mod compressor;
mod fft;
mod oscillator;
mod render;

pub(super) use compressor::Compressor;
pub(super) use fft::spectrum;
pub(super) use oscillator::{Oscillator, Waveform};
pub(super) use render::{ChannelMode, Channels, Node, Observation, Processor, RenderError, render};

pub(super) const MAX_FFT_SIZE: usize = 32768;

pub(super) struct Param {
    value: f32,
    events: std::iter::Peekable<std::vec::IntoIter<(usize, f32)>>,
    k_rate: bool,
}

impl Param {
    pub(super) fn new(value: f32, events: Vec<(usize, f32)>, k_rate: bool) -> Self {
        Self {
            value,
            events: events.into_iter().peekable(),
            k_rate,
        }
    }

    fn at(&mut self, frame: usize, quantum: usize) -> f64 {
        let frame = if self.k_rate {
            frame - frame % quantum
        } else {
            frame
        };
        while let Some((_, value)) = self.events.next_if(|(at, _)| *at <= frame) {
            self.value = value;
        }
        f64::from(self.value)
    }
}

pub(super) fn first_frame(time: f64, sample_rate: f64) -> usize {
    (time * sample_rate).ceil() as usize
}
