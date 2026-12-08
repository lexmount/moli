use std::time::Instant;

use anyhow::Result;

use super::{AudioPlayback, callback_start};

pub(super) fn open(playback: AudioPlayback) -> Result<coreaudio::audio_unit::AudioUnit> {
    use coreaudio::audio_unit::{
        AudioUnit, Element, IOType, SampleFormat, Scope,
        audio_format::{AudioTimeStampFlags, LinearPcmFlags},
        render_callback::{Args, data::NonInterleaved},
    };
    use objc2_core_audio::{AudioConvertHostTimeToNanos, AudioGetCurrentHostTime};

    let mut unit = AudioUnit::new(IOType::DefaultOutput)?;
    let mut format = unit.output_stream_format()?;
    format.sample_format = SampleFormat::F32;
    format.flags =
        LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED | LinearPcmFlags::IS_NON_INTERLEAVED;
    unit.set_stream_format(format, Scope::Input, Element::Output)?;
    unit.set_render_callback(move |mut args: Args<NonInterleaved<f32>>| {
        let Some(state) = playback.0.try_lock() else {
            for plane in args.data.channels_mut() {
                plane.fill(0.0);
            }
            return Ok(());
        };
        let Some(clock) = state.clock.filter(|_| state.gain != 0.0) else {
            for plane in args.data.channels_mut() {
                plane.fill(0.0);
            }
            return Ok(());
        };
        // A late callback still fills the device's requested sample span.
        // Preserve the sign to avoid jumping ahead by the callback lateness.
        let now = Instant::now();
        let flags = AudioTimeStampFlags::from_bits_truncate(args.time_stamp.mFlags.0);
        let host_offset = if flags.contains(AudioTimeStampFlags::HOST_TIME_VALID) {
            let host_now = unsafe { AudioGetCurrentHostTime() };
            let host_time = args.time_stamp.mHostTime;
            let nanos = unsafe { AudioConvertHostTimeToNanos(host_time.abs_diff(host_now)) };
            let seconds = std::time::Duration::from_nanos(nanos).as_secs_f64();
            if host_time < host_now {
                -seconds
            } else {
                seconds
            }
        } else {
            0.0
        };
        let start = callback_start(clock.anchor, now, host_offset);
        // On play, seek, or a rate change, the span may begin before this
        // clock anchor. Leave that portion silent and start on the right sample.
        let leading_silence = (-start * format.sample_rate).ceil() as usize;
        let step = clock.rate / format.sample_rate;
        let time =
            clock.position + (start + leading_silence as f64 / format.sample_rate) * clock.rate;
        let mut planes = args.data.channels_mut();
        let Some(left) = planes.next() else {
            return Ok(());
        };
        let split = leading_silence.min(left.len());
        let (silence, left) = left.split_at_mut(split);
        silence.fill(0.0);
        let frames = state.frames(time, step, clock.limit);
        if let Some(right) = planes.next() {
            let (silence, right) = right.split_at_mut(split);
            silence.fill(0.0);
            for ((left, right), [l, r]) in left.iter_mut().zip(right).zip(frames) {
                *left = l;
                *right = r;
            }
        } else {
            for (out, [l, r]) in left.iter_mut().zip(frames) {
                *out = (l + r) * 0.5;
            }
        }
        for plane in planes {
            plane.fill(0.0);
        }
        Ok(())
    })?;
    unit.start()?;
    Ok(unit)
}
