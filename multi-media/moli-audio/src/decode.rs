//! Whole-file Web Audio decoding. Keep the compressed input and both PCM
//! allocations bounded even if the container's reported duration is incorrect.

use std::{io::Cursor, sync::Arc};
use symphonia::core::{formats::TrackType, io::MediaSourceStream};

use crate::dsp::MAX_PCM_BYTES;

pub const MAX_ENCODED_BYTES: usize = 32 * 1024 * 1024;
const MAX_SAMPLES: usize = MAX_PCM_BYTES / size_of::<f32>();

#[derive(Debug)]
pub struct Decoded {
    pub rate: f64,
    pub channels: Arc<[Vec<f32>]>,
}

pub fn decode(bytes: Vec<u8>, rate: f64) -> Option<Decoded> {
    if bytes.len() > MAX_ENCODED_BYTES || !(3000.0..=768000.0).contains(&rate) {
        return None;
    }
    let edit = presentation_edit(&bytes);
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut reader = symphonia::default::get_probe()
        .probe(
            &Default::default(),
            stream,
            Default::default(),
            Default::default(),
        )
        .ok()?;
    let track = reader.default_track(TrackType::Audio)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(track.codec_params.as_ref()?.audio()?, &Default::default())
        .ok()?;
    let id = track.id;
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut planes: Vec<Vec<f32>> = Vec::new();
    let mut sample_rate = 0;
    while let Some(packet) = reader.next_packet().ok()? {
        if packet.track_id != id {
            continue;
        }
        let pcm = decoder.decode(&packet).ok()?;
        let count = pcm.spec().channels().count();
        if channels.is_empty() {
            sample_rate = pcm.spec().rate();
            if !(1..=2).contains(&count) || sample_rate == 0 {
                return None;
            }
            channels.resize_with(count, Vec::new);
        }
        if pcm.spec().rate() != sample_rate
            || count != channels.len()
            || channels[0].len().checked_add(pcm.frames())? > MAX_SAMPLES / count
        {
            return None;
        }
        pcm.copy_to_vecs_planar(&mut planes);
        for (channel, plane) in channels.iter_mut().zip(&planes) {
            channel.try_reserve(plane.len()).ok()?;
            channel.extend_from_slice(plane);
        }
    }
    // Symphonia 0.6 returns full AAC packets, including encoder priming
    // and the padded last packet. Apply the presentation edit before resampling.
    if let Some((start, duration)) = edit {
        let offset = (start * f64::from(sample_rate)).round() as usize;
        let frames = (duration * f64::from(sample_rate)).round() as usize;
        for channel in &mut channels {
            channel.drain(..offset.min(channel.len()));
            channel.truncate(frames);
        }
    }
    let length = channels.first()?.len();
    let ratio = f64::from(sample_rate) / rate;
    let frames = (length as f64 / ratio).round() as usize;
    if frames == 0 || frames > MAX_SAMPLES / channels.len() {
        return None;
    }
    if ratio != 1.0 {
        for channel in &mut channels {
            let mut out = Vec::new();
            out.try_reserve_exact(frames).ok()?;
            for frame in 0..frames {
                let pos = frame as f64 * ratio;
                let i = (pos as usize).min(length - 1);
                let a = channel[i];
                let b = channel[(i + 1).min(length - 1)];
                out.push(crate::pcm::interpolate(a, b, pos - i as f64));
            }
            *channel = out;
        }
    }
    Some(Decoded {
        rate,
        channels: channels.into(),
    })
}

// A single, normal-speed edit on a single track is the gapless M4A case.
// Ignore other timelines rather than applying another track's edit to audio.
fn presentation_edit(data: &[u8]) -> Option<(f64, f64)> {
    fn atom<'a>(mut data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
        let mut found = None;
        while !data.is_empty() {
            let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
            let body = data.get(8..size)?;
            if data.get(4..8)? == name && found.replace(body).is_some() {
                return None;
            }
            data = &data[size..];
        }
        found
    }
    fn scale(header: &[u8]) -> Option<f64> {
        let offset = match header.first()? {
            0 => 12,
            1 => 20,
            _ => return None,
        };
        let value = u32::from_be_bytes(header.get(offset..offset + 4)?.try_into().ok()?);
        (value != 0).then_some(f64::from(value))
    }
    let movie = atom(data, b"moov")?;
    let track = atom(movie, b"trak")?;
    let edit = atom(atom(track, b"edts")?, b"elst")?;
    if edit.len() != 20 || edit[..8] != [0, 0, 0, 0, 0, 0, 0, 1] || edit[16..] != [0, 1, 0, 0] {
        return None;
    }
    let duration = u32::from_be_bytes(edit[8..12].try_into().ok()?);
    let start = i32::from_be_bytes(edit[12..16].try_into().ok()?);
    let media_scale = scale(atom(atom(track, b"mdia")?, b"mdhd")?)?;
    let movie_scale = scale(atom(movie, b"mvhd")?)?;
    (start >= 0 && duration > 0).then_some((
        f64::from(start) / media_scale,
        f64::from(duration) / movie_scale,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m4a_edits_use_separate_media_and_movie_timescales() {
        fn atom(kind: &[u8; 4], contents: &[u8]) -> Vec<u8> {
            let length = (contents.len() as u32 + 8).to_be_bytes();
            [length.as_slice(), kind, contents].concat()
        }
        let header = |scale: u32| [[0; 12].as_slice(), &scale.to_be_bytes()].concat();
        let movie = atom(b"mvhd", &header(1000));
        let media = atom(b"mdia", &atom(b"mdhd", &header(48000)));
        let edit: Vec<u8> = [0_u32, 1, 74000, 1280, 1 << 16]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        let edits = atom(b"edts", &atom(b"elst", &edit));
        let track = atom(b"trak", &[media, edits].concat());
        let data = atom(b"moov", &[movie.clone(), track.clone()].concat());
        assert_eq!(presentation_edit(&data), Some((1280.0 / 48000.0, 74.0)));
        assert_eq!(presentation_edit(&data[..data.len() - 1]), None);
        let multiple = atom(b"moov", &[movie, track.clone(), track].concat());
        assert_eq!(presentation_edit(&multiple), None);
    }

    #[test]
    fn decode_wav_resamples_to_the_context_clock() {
        let mut wav = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x08\0\0\0".to_vec();
        wav.extend(
            [0_i16, 16384, 0, -16384]
                .into_iter()
                .flat_map(i16::to_le_bytes),
        );
        let decoded = decode(wav, 16000.0).unwrap();
        assert_eq!(decoded.rate, 16000.0);
        assert_eq!(
            decoded.channels[0],
            [0.0, 0.25, 0.5, 0.25, 0.0, -0.25, -0.5, -0.5]
        );
        assert!(decode(vec![0; 64], 44100.0).is_none());
    }
}
