//! Shared stereo output for media tracks and realtime AudioContexts.
//! The embedder selects the platform backend. Producers can register from the
//! media worker or the renderer without moving any JS handles between them.

use parking_lot::Mutex;
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

#[cfg(feature = "system-output")]
#[cfg_attr(target_os = "macos", path = "output/coreaudio.rs")]
#[cfg_attr(not(target_os = "macos"), path = "output/miniaudio.rs")]
mod device;

/// A running device. Dropping the last stream releases the device on the
/// control thread, never from its own callback.
pub type DeviceHandle = Box<dyn Send>;
type OpenDevice = fn(Output) -> Option<DeviceHandle>;

/// Select inputs at startup even when Cargo has unified the two clients' features.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    MediaOnly,
    MediaAndWebAudio,
}

pub(crate) trait Source: Send + Sync {
    fn is_web_audio(&self) -> bool {
        false
    }

    /// Add this source's contribution at the output rate. A busy source skips
    /// the callback without silencing other sources.
    fn mix(&self, frames: &mut [[f32; 2]], rate: u32, start: Instant);
}

type Inputs = Arc<Mutex<Vec<Arc<dyn Source>>>>;

struct Mixer {
    mode: OutputMode,
    open: OpenDevice,
    device: Mutex<Option<DeviceHandle>>,
    inputs: Inputs,
}

static MIXER: OnceLock<Mixer> = OnceLock::new();

/// Select the system playback device. It opens lazily on the first active stream.
#[cfg(feature = "system-output")]
pub fn install_system_output(mode: OutputMode) {
    install_output(mode, device::open);
}

/// Register once during desktop startup. Decoding alone never opens a device.
pub fn install_output(mode: OutputMode, open: OpenDevice) {
    let _ = MIXER.set(Mixer {
        mode,
        open,
        device: Mutex::default(),
        inputs: Inputs::default(),
    });
}

/// Cargo can enable audio-ext for a headless client as well. Only a client
/// that installed Web Audio output should drive contexts from the device.
#[cfg(feature = "audio-ext")]
pub fn web_audio_enabled() -> bool {
    MIXER
        .get()
        .is_some_and(|mixer| mixer.mode == OutputMode::MediaAndWebAudio)
}

/// An active input. Its owner must release any source locks before connecting
/// or dropping this guard. The device may synchronously run its callback.
pub(crate) struct Stream(Arc<dyn Source>);

impl Stream {
    pub(crate) fn connect(source: Arc<dyn Source>) -> Option<Self> {
        let mixer = MIXER.get()?;
        if mixer.mode == OutputMode::MediaOnly && source.is_web_audio() {
            return None;
        }
        let mut device = mixer.device.lock();
        if device.is_none() {
            let output = Output {
                inputs: mixer.inputs.clone(),
            };
            *device = Some((mixer.open)(output)?);
        }
        mixer.inputs.lock().push(source.clone());
        Some(Self(source))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let mixer = MIXER.get().expect("connected output");
        let mut device = mixer.device.lock();
        let mut inputs = mixer.inputs.lock();
        inputs.retain(|source| !Arc::ptr_eq(source, &self.0));
        if inputs.is_empty() {
            // Stopping the device may join the callback. It must be able to
            // observe an empty input list while the device is being released.
            drop(inputs);
            *device = None;
        }
    }
}

pub struct Output {
    inputs: Inputs,
}

impl Output {
    /// Fill interleaved stereo PCM for the requested device time span.
    pub fn render(&mut self, samples: &mut [f32], rate: u32, start: Instant) {
        samples.fill(0.0);
        let Some(inputs) = self.inputs.try_lock() else {
            return;
        };
        if rate == 0 {
            return;
        }
        let (frames, _) = samples.as_chunks_mut::<2>();
        for input in inputs.iter() {
            input.mix(frames, rate, start);
        }
        drop(inputs);
        for value in samples {
            *value = value.clamp(-1.0, 1.0);
        }
    }
}

pub(crate) fn add(frame: &mut [f32; 2], samples: [f32; 2]) {
    for (out, value) in frame.iter_mut().zip(samples) {
        if value.is_finite() {
            *out += value;
        }
    }
}
