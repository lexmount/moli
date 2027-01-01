//! Use the system frameworks directly on macOS. miniaudio's relative framework
//! paths can fail to load and silently select its null device.

use super::{DeviceHandle, Output};
use coreaudio::audio_unit::{
    AudioUnit, Element, IOType, SampleFormat, Scope,
    audio_format::{AudioTimeStampFlags, LinearPcmFlags},
    render_callback::{Args, data::Interleaved},
};
use objc2_core_audio::{AudioConvertHostTimeToNanos, AudioGetCurrentHostTime};
use std::time::{Duration, Instant};

pub(super) fn open(output: Output) -> Option<DeviceHandle> {
    let unit = start(output)
        .inspect_err(|error| eprintln!("Could not start CoreAudio output: {error}"))
        .ok()?;
    Some(Box::new(unit))
}

fn start(mut output: Output) -> Result<AudioUnit, coreaudio::Error> {
    let mut unit = AudioUnit::new(IOType::DefaultOutput)?;
    let mut format = unit.output_stream_format()?;
    format.channels = 2;
    format.sample_format = SampleFormat::F32;
    format.flags = LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED;
    unit.set_stream_format(format, Scope::Input, Element::Output)?;
    let rate = format.sample_rate.round() as u32;
    unit.set_render_callback(move |args: Args<Interleaved<f32>>| {
        let timestamp = args.time_stamp;
        let flags = AudioTimeStampFlags::from_bits_truncate(timestamp.mFlags.0);
        let start = if flags.contains(AudioTimeStampFlags::HOST_TIME_VALID) {
            presentation_time(timestamp.mHostTime)
        } else {
            Instant::now()
        };
        output.render(args.data.buffer, rate, start);
        Ok(())
    })?;
    unit.start()?;
    Ok(unit)
}

// A late callback must still start at the requested sample, even if its
// timestamp is in the past relative to the media clock.
fn presentation_time(host_time: u64) -> Instant {
    let now = Instant::now();
    // SAFETY: Both CoreAudio clock functions operate on scalar host ticks.
    let host_now = unsafe { AudioGetCurrentHostTime() };
    let nanos = unsafe { AudioConvertHostTimeToNanos(host_time.abs_diff(host_now)) };
    let offset = Duration::from_nanos(nanos);
    if host_time < host_now {
        now.checked_sub(offset)
    } else {
        now.checked_add(offset)
    }
    .unwrap_or(now)
}
