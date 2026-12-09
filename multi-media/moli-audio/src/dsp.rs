//! Offline signal processing. The host snapshots nodes and controls before
//! rendering, and publishes output only after the graph has completed.

mod biquad;
mod buffer_source;
mod compressor;
mod constant_source;
mod convolver;
mod delay;
mod fft;
mod filter_channels;
pub mod format;
mod hrtf;
mod iir;
mod oscillator;
mod panner;
mod param;
mod render;
mod script_processor;
mod wave_shaper;

pub use biquad::{Biquad, BiquadFilterType, BiquadFrequencyResponse};
pub use buffer_source::{BufferSource, BufferSourceOptions, BufferSourceSchedule};
pub use compressor::Compressor;
pub use constant_source::ConstantSource;
pub use convolver::Convolver;
pub use delay::Delay;
pub use fft::spectrum;
pub use iir::{
    IirFilter, MAX_COEFFICIENTS as MAX_IIR_COEFFICIENTS,
    frequency_response as iir_frequency_response,
};
pub use oscillator::{Oscillator, PeriodicWave, Waveform};
pub use panner::{DistanceModel, Panner, PannerSettings, PanningModel};
pub use param::{AutomationEvent, AutomationKind, Param, cancel_and_hold, cancel_scheduled_values};
pub use render::worklet::{
    Worklet, WorkletClock, WorkletOutput, WorkletQuantum, WorkletRenderer, WorkletState,
};
pub use render::{
    ChannelMode, Channels, InputConnection, MAX_PCM_SAMPLES, Node, Observation, Processor,
    RenderError, RenderFrames, RenderSession, Rendered, render,
};

pub use render::MAX_PCM_BYTES;
pub use script_processor::{ScriptProcessor, ScriptProcessorBlock};
pub use wave_shaper::{Oversampling, WaveShaper};

pub const MAX_FFT_SIZE: usize = 32768;

pub fn first_frame(time: f64, sample_rate: f64) -> usize {
    (time * sample_rate).ceil() as usize
}
