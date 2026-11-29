use moli_webapi::{
    audio_data::{AudioDataClonePayload, AudioDataInfo, AudioSampleFormat},
    encoded_chunk::ChunkClonePayload,
};

#[derive(Clone, Copy)]
enum Encoding {
    U8,
    S16,
    S24,
    S32,
    F32,
    ALaw,
    MuLaw,
}

const CODECS: &[(&str, Encoding)] = &[
    ("pcm-u8", Encoding::U8),
    ("pcm-s16", Encoding::S16),
    ("pcm-s24", Encoding::S24),
    ("pcm-s32", Encoding::S32),
    ("pcm-f32", Encoding::F32),
    ("alaw", Encoding::ALaw),
    ("ulaw", Encoding::MuLaw),
];

pub(super) fn encoding_index(codec: &[u16]) -> Option<u32> {
    CODECS
        .iter()
        .position(|(name, _)| name.encode_utf16().eq(codec.iter().copied()))
        .map(|index| index as u32)
}

pub(super) fn decode(
    encoding: u32,
    sample_rate: u32,
    number_of_channels: u32,
    chunk: ChunkClonePayload,
) -> Result<Option<AudioDataClonePayload>, ()> {
    let encoding = CODECS[encoding as usize].1;
    let (sample_bytes, format) = match encoding {
        Encoding::U8 => (1, AudioSampleFormat::U8),
        Encoding::S16 => (2, AudioSampleFormat::S16),
        Encoding::S24 => (3, AudioSampleFormat::S32),
        Encoding::S32 => (4, AudioSampleFormat::S32),
        Encoding::F32 => (4, AudioSampleFormat::F32),
        Encoding::ALaw | Encoding::MuLaw => (1, AudioSampleFormat::S16),
    };
    if chunk.bytes.is_empty() {
        return Ok(None);
    }
    let frame_bytes = (number_of_channels as usize)
        .checked_mul(sample_bytes)
        .ok_or(())?;
    if !chunk.bytes.len().is_multiple_of(frame_bytes) {
        return Err(());
    }
    let number_of_frames = u32::try_from(chunk.bytes.len() / frame_bytes).map_err(|_| ())?;
    let bytes = match encoding {
        Encoding::ALaw => chunk
            .bytes
            .into_iter()
            .flat_map(|code| alaw(code).to_ne_bytes())
            .collect(),
        Encoding::MuLaw => chunk
            .bytes
            .into_iter()
            .flat_map(|code| mulaw(code).to_ne_bytes())
            .collect(),
        // Widen signed samples with the same full-scale range in the output format.
        Encoding::S24 => chunk
            .bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[low, middle, high]| {
                i32::from_le_bytes([0, low, middle, high]).to_ne_bytes()
            })
            .collect(),
        _ => {
            let mut bytes = chunk.bytes;
            if cfg!(target_endian = "big") && sample_bytes > 1 {
                for sample in bytes.chunks_exact_mut(sample_bytes) {
                    sample.reverse();
                }
            }
            bytes
        }
    };
    Ok(Some(AudioDataClonePayload {
        info: AudioDataInfo {
            format,
            sample_rate: sample_rate as f32,
            number_of_frames,
            number_of_channels,
            timestamp: chunk.timestamp,
        },
        bytes,
    }))
}

fn alaw(code: u8) -> i16 {
    let bits = code ^ 0x55;
    let mantissa = i16::from(bits & 0x0f) << 4;
    let segment = (bits >> 4) & 0x07;
    let magnitude = if segment == 0 {
        mantissa + 8
    } else {
        (mantissa + 0x108) << (segment - 1)
    };
    if bits & 0x80 == 0 {
        -magnitude
    } else {
        magnitude
    }
}

fn mulaw(code: u8) -> i16 {
    let bits = !code;
    let mantissa = (i16::from(bits & 0x0f) << 3) + 0x84;
    let magnitude = (mantissa << ((bits >> 4) & 0x07)) - 0x84;
    if bits & 0x80 == 0 {
        magnitude
    } else {
        -magnitude
    }
}
