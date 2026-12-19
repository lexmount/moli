//! Whole-file audio decoding and sample-rate conversion.

use std::{f64::consts::PI, io::Cursor, mem::size_of, sync::OnceLock};

use symphonia::{
    core::{codecs::audio::AudioDecoderOptions, formats::probe::Hint, io::MediaSourceStream},
    default::{get_codecs, get_probe},
};

const MAX_PCM_SAMPLES: usize = 128 * 1024 * 1024 / size_of::<f32>();

const MAX_CHANNELS: usize = 32;
const FILTER_RADIUS: usize = 16;
const FILTER_PHASES: usize = 256;

pub struct DecodedAudio {
    pub frames: usize,
    pub channels: Vec<Vec<u8>>,
}

/// Decode the first audio track to planar native-endian float samples at the requested rate.
pub fn decode_audio_file(
    bytes: Vec<u8>,
    target_rate: f64,
    cancelled: impl Fn() -> bool,
) -> Option<DecodedAudio> {
    if cancelled() || !target_rate.is_finite() || target_rate <= 0.0 {
        return None;
    }
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut format = get_probe()
        .probe(&Hint::new(), stream, Default::default(), Default::default())
        .ok()?;
    let (track, parameters) = format
        .tracks()
        .iter()
        .find_map(|track| Some((track, track.codec_params.as_ref()?.audio()?)))?;
    let track_id = track.id;

    if let (Some(frames), Some(rate), Some(channels)) = (
        track.num_frames,
        parameters.sample_rate,
        parameters.channels.as_ref(),
    ) {
        validate_size(
            usize::try_from(frames).ok()?,
            rate,
            channels.count(),
            target_rate,
        )?;
    }

    let mut decoder = get_codecs()
        .make_audio_decoder(parameters, &AudioDecoderOptions::default())
        .ok()?;
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut audio_spec = None;
    let mut frame_count: usize = 0;
    loop {
        if cancelled() {
            return None;
        }
        let Some(packet) = format.next_packet().ok()? else {
            break;
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = decoder.decode(&packet).ok()?;
        let spec = decoded.spec();
        let channel_count = spec.channels().count();
        let next_frame = frame_count.checked_add(decoded.frames())?;
        validate_size(next_frame, spec.rate(), channel_count, target_rate)?;
        if let Some(previous) = &audio_spec {
            if previous != spec {
                return None;
            }
        } else {
            audio_spec = Some(spec.clone());
            channels.resize_with(channel_count, Vec::new);
        }

        let mut output = Vec::with_capacity(channel_count);
        for plane in &mut channels {
            plane.try_reserve(decoded.frames()).ok()?;
            plane.resize(next_frame, 0.0);
            output.push(&mut plane[frame_count..next_frame]);
        }
        decoded.copy_to_slice_planar(&mut output);
        frame_count = next_frame;
    }

    let source_rate = audio_spec?.rate();
    let frames = validate_size(frame_count, source_rate, channels.len(), target_rate)?;
    if frames == 0 || cancelled() {
        return None;
    }
    let byte_length = frames * size_of::<f32>();
    let mut output = Vec::with_capacity(channels.len());
    for _ in 0..channels.len() {
        let mut plane = Vec::new();
        plane.try_reserve_exact(byte_length).ok()?;
        output.push(plane);
    }
    if f64::from(source_rate) == target_rate {
        for (samples, plane) in channels.into_iter().zip(&mut output) {
            plane.extend(samples.into_iter().flat_map(f32::to_ne_bytes));
        }
    } else {
        resample(
            &channels,
            &mut output,
            frames,
            target_rate / f64::from(source_rate),
            cancelled,
        )?;
    }
    Some(DecodedAudio {
        frames,
        channels: output,
    })
}

fn validate_size(
    frames: usize,
    source_rate: u32,
    channels: usize,
    target_rate: f64,
) -> Option<usize> {
    if source_rate == 0 || !(1..=MAX_CHANNELS).contains(&channels) {
        return None;
    }
    let max_frames = MAX_PCM_SAMPLES / channels;
    let output_frames = (frames as f64 * target_rate / f64::from(source_rate)).floor();
    if frames > max_frames || output_frames > max_frames as f64 {
        return None;
    }
    Some(output_frames as usize)
}

// Store the positive half of the Blackman-windowed sinc. Each phase shares
// this table, and every channel shares the weights for the same output frame.
fn sinc_table() -> &'static [f64] {
    static TABLE: OnceLock<Vec<f64>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=FILTER_RADIUS * FILTER_PHASES)
            .map(|index| {
                let position = index as f64 / FILTER_PHASES as f64;
                let angle = PI * position / FILTER_RADIUS as f64;
                let window = 0.42 + 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos();
                let x = PI * position;
                if index == 0 {
                    1.0
                } else {
                    window * x.sin() / x
                }
            })
            .collect()
    })
}

fn resample(
    input: &[Vec<f32>],
    output: &mut [Vec<u8>],
    frames: usize,
    ratio: f64,
    cancelled: impl Fn() -> bool,
) -> Option<()> {
    let cutoff = ratio.min(1.0);
    let radius = FILTER_RADIUS as f64 / cutoff;
    let available = input.first()?.len();
    let kernel = sinc_table();
    for frame in 0..frames {
        if frame.is_multiple_of(4096) && cancelled() {
            return None;
        }
        let position = frame as f64 / ratio;
        let start = (position - radius).ceil().max(0.0) as usize;
        let end = ((position + radius).ceil() as usize).min(available);
        let mut channels = [0.0; MAX_CHANNELS];
        let mut sum = 0.0;
        for index in start..end {
            let distance = (position - index as f64).abs() * cutoff * FILTER_PHASES as f64;
            let phase = distance as usize;
            let Some(weights) = kernel.get(phase..=phase + 1) else {
                continue;
            };
            let weight = weights[0] + (weights[1] - weights[0]) * (distance - phase as f64);
            sum += weight;
            for (output, plane) in channels.iter_mut().zip(input) {
                *output += f64::from(plane[index]) * weight;
            }
        }
        for (plane, sample) in output.iter_mut().zip(channels) {
            plane.extend_from_slice(&((sample / sum) as f32).to_ne_bytes());
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo_wave() -> Vec<u8> {
        let mut wav = b"RIFF".to_vec();
        let data_len = 64u32 * 4;
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(8000u32.to_le_bytes());
        wav.extend(32000u32.to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        for _ in 0..64 {
            wav.extend(16384i16.to_le_bytes());
            wav.extend((-8192i16).to_le_bytes());
        }
        wav
    }
    #[test]
    fn audio_decode_planar_samples_preserve_channels_and_resampled_dc() {
        for (rate, expected) in [(8000., 64), (16000., 128), (4000., 32)] {
            let audio = decode_audio_file(stereo_wave(), rate, || false).unwrap();
            assert_eq!(audio.frames, expected);
            assert_eq!(audio.channels.len(), 2);
            for (plane, level) in audio.channels.iter().zip([0.5, -0.25]) {
                assert_eq!(plane.len(), 4 * expected);
                for &bytes in plane.as_chunks::<4>().0 {
                    assert!((f32::from_ne_bytes(bytes) - level).abs() < 1e-6);
                }
            }
        }
    }
    #[test]
    fn audio_decode_rejects_bad_rates_truncated_files_and_cancellation() {
        for rate in [0., f64::NAN, f64::INFINITY, 1e14] {
            assert!(decode_audio_file(stereo_wave(), rate, || false).is_none());
        }
        assert!(decode_audio_file(stereo_wave()[..32].to_vec(), 8000., || false).is_none());
        let calls = std::cell::Cell::new(0);
        assert!(
            decode_audio_file(stereo_wave(), 16000., || {
                calls.set(calls.get() + 1);
                calls.get() > 1
            })
            .is_none()
        );
        assert_eq!(calls.get(), 2);
    }
}
