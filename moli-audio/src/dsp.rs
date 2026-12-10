//! Offline signal processing. The host snapshots nodes and controls before
//! rendering, and publishes output only after the graph has completed.

mod biquad;
mod compressor;
mod fft;
mod iir;
mod oscillator;
mod render;

pub use biquad::{BiquadFilterType, BiquadFrequencyResponse};
pub use compressor::Compressor;
pub use fft::spectrum;
pub use iir::{
    IirFilter, MAX_COEFFICIENTS as MAX_IIR_COEFFICIENTS,
    frequency_response as iir_frequency_response,
};
pub use oscillator::{Oscillator, Waveform};
pub use render::{
    ChannelMode, Channels, Node, Observation, Processor, RenderError, RenderFrames, Rendered,
    render,
};

pub const MAX_FFT_SIZE: usize = 32768;

pub struct Param {
    value: f32,
    current_value: f32,
    events: std::iter::Peekable<std::vec::IntoIter<(usize, f32)>>,
    k_rate: bool,
}

impl Param {
    pub fn new(value: f32, events: Vec<(usize, f32)>, k_rate: bool) -> Self {
        Self {
            value,
            current_value: value,
            events: events.into_iter().peekable(),
            k_rate,
        }
    }

    fn advance_to(&mut self, frame: usize) {
        while let Some((_, value)) = self.events.next_if(|(at, _)| *at <= frame) {
            self.value = value;
        }
    }

    fn begin_quantum(&mut self, frame: usize) {
        self.advance_to(frame);
        // AudioParam.value samples the intrinsic value at the start of the quantum.
        self.current_value = self.value;
    }

    fn at(&mut self, frame: usize) -> f32 {
        if !self.k_rate {
            self.advance_to(frame);
        }
        self.value
    }

    fn next_change(&mut self) -> Option<usize> {
        if self.k_rate {
            return None;
        }
        self.events.peek().map(|&(frame, _)| frame)
    }

    fn current_value(&self) -> f32 {
        self.current_value
    }
}

pub fn first_frame(time: f64, sample_rate: f64) -> usize {
    (time * sample_rate).ceil() as usize
}
