//! One system device shared by all Web Audio and media streams in Molio.

use miniaudio::{Device, DeviceConfig, DeviceType, Format};
use moli_audio::output::{DeviceHandle, Output};
use std::time::{Duration, Instant};

pub(super) fn open(mut output: Output) -> Option<DeviceHandle> {
    let mut config = DeviceConfig::new(DeviceType::Playback);
    config.playback_mut().set_format(Format::F32);
    config.playback_mut().set_channels(2);
    // Leave the device at its native rate. Each input keeps its own clock.
    let mut device = Device::new(None, &config)
        .inspect_err(|error| eprintln!("Molio could not open audio output: {error}"))
        .ok()?;
    let mut next = None;
    device.set_data_callback(move |device, frames, _| {
        let rate = device.sample_rate();
        let samples = frames.as_samples_mut::<f32>();
        let span = Duration::from_secs_f64(samples.len() as f64 / (2.0 * f64::from(rate)));
        // miniaudio supplies a frame count without a presentation timestamp.
        // Keep successive spans contiguous across callback jitter, but resync
        // with the media clock after an underrun or a device interruption.
        let now = Instant::now();
        let start = next
            .filter(|&time| now.max(time) - now.min(time) <= span * 2)
            .unwrap_or(now);
        output.render(samples, rate, start);
        next = Some(start + span);
    });
    device
        .start()
        .inspect_err(|error| eprintln!("Molio could not start audio output: {error}"))
        .ok()?;
    Some(Box::new(device))
}
