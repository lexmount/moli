use moli_webapi::{
    audio_data::{AudioDataClonePayload, AudioDataInfo, AudioSampleFormat},
    encoded_chunk::ChunkClonePayload,
};
use rusty_flac::{FrameDecoder, StreamInfo};

const STREAMINFO_SIZE: u8 = 34;

pub(super) fn supports_codec(codec: &[u16]) -> bool {
    "flac".encode_utf16().eq(codec.iter().copied())
}

pub(super) struct Decoder(FrameDecoder);

impl Decoder {
    pub(super) fn new(description: &[u8]) -> Option<Self> {
        let [
            b'f',
            b'L',
            b'a',
            b'C',
            block_type,
            0,
            0,
            STREAMINFO_SIZE,
            blocks @ ..,
        ] = description
        else {
            return None;
        };
        if block_type & 0x7f != 0 {
            return None;
        }
        // The first metadata block is STREAMINFO. Subsequent metadata blocks
        // do not supply parameters for decoding WebCodecs chunks.
        let info = StreamInfo::parse(blocks).ok()?;
        if info.min_block_size < 16
            || info.max_block_size < info.min_block_size
            || (info.min_frame_size != 0
                && info.max_frame_size != 0
                && info.max_frame_size < info.min_frame_size)
            || info.sample_rate == 0
            || info.bits_per_sample < 4
        {
            return None;
        }
        FrameDecoder::new(info).ok().map(Self)
    }

    pub(super) fn decode(&mut self, chunk: ChunkClonePayload) -> Result<AudioDataClonePayload, ()> {
        let mut samples = Vec::<i32>::new();
        let (frames, bytes_used) = self
            .0
            .decode_frame_interleaved(&chunk.bytes, &mut samples)
            .map_err(|_| ())?;
        if bytes_used != chunk.bytes.len() {
            return Err(());
        }
        let info = self.0.streaminfo();
        // AudioData uses the full signed 32-bit range even when the encoded
        // samples have a smaller width.
        let shift = i32::BITS - info.bits_per_sample;
        let bytes = samples
            .into_iter()
            .flat_map(|sample| (sample << shift).to_ne_bytes())
            .collect();
        Ok(AudioDataClonePayload {
            info: AudioDataInfo {
                format: AudioSampleFormat::S32,
                sample_rate: info.sample_rate as f32,
                number_of_frames: u32::try_from(frames).map_err(|_| ())?,
                number_of_channels: info.channels,
                timestamp: chunk.timestamp,
            },
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use moli_webapi::encoded_chunk::ChunkType;

    use super::*;

    #[test]
    fn preserves_full_width_stereo_samples() {
        let expected: Vec<i32> = (0..32)
            .flat_map(|index| {
                let left = 1_100_000_003 + index * 54_321;
                [left, 3 - left]
            })
            .collect();
        let mut encoder = rusty_flac::Encoder::new(32_000, 2, 32).unwrap();
        encoder.push_interleaved(&expected).unwrap();
        let (mut frames, info) = encoder.finish_frames();
        assert_eq!(frames.len(), 1);

        let mut decoder = Decoder::new(&info.stream_header()).unwrap();
        let audio = decoder
            .decode(ChunkClonePayload {
                kind: ChunkType::Key,
                timestamp: -20,
                duration: None,
                bytes: frames.pop().unwrap().data,
            })
            .unwrap();
        assert_eq!(audio.info.format, AudioSampleFormat::S32);
        assert_eq!(audio.info.sample_rate, 32_000.0);
        assert_eq!(audio.info.number_of_channels, 2);
        assert_eq!(audio.info.number_of_frames, 32);
        assert_eq!(audio.info.timestamp, -20);
        let (samples, remainder) = audio.bytes.as_chunks();
        assert!(remainder.is_empty());
        let samples: Vec<_> = samples.iter().copied().map(i32::from_ne_bytes).collect();
        assert_eq!(samples, expected);
    }
}
