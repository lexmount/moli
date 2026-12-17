use super::{AudioDataClonePayload, AudioDataInfo, AudioSampleFormat};
use crate::encoded_chunk::ChunkClonePayload;
use moli_audio::pcm::{Encoding, SampleType};

const CODECS: &[(&str, Encoding)] = &[
    ("pcm-u8", Encoding::U8),
    ("pcm-s16", Encoding::S16),
    ("pcm-s24", Encoding::S24),
    ("pcm-s32", Encoding::S32),
    ("pcm-f32", Encoding::F32),
    ("alaw", Encoding::ALaw),
    ("ulaw", Encoding::MuLaw),
];

/// A validated interleaved PCM configuration. Each input chunk stands alone.
#[derive(Clone, Copy, Debug)]
pub struct PcmDecoder {
    encoding: Encoding,
    sample_rate: u32,
    channels: u32,
}

impl PcmDecoder {
    pub fn new(codec: &[u16], sample_rate: u32, channels: u32) -> Option<Self> {
        if sample_rate == 0 || channels == 0 {
            return None;
        }
        let &(_, encoding) = CODECS
            .iter()
            .find(|(name, _)| name.encode_utf16().eq(codec.iter().copied()))?;
        Some(Self {
            encoding,
            sample_rate,
            channels,
        })
    }

    /// Empty chunks yield no output. Return the decoder error for an incomplete
    /// interleaved frame or a layout that cannot be represented by AudioData.
    pub fn decode(
        self,
        chunk: ChunkClonePayload,
    ) -> Result<Option<AudioDataClonePayload>, PcmDecodeError> {
        if chunk.bytes.is_empty() {
            return Ok(None);
        }
        let (layout, bytes) = self
            .encoding
            .decode(self.channels as usize, chunk.bytes)
            .ok_or(PcmDecodeError)?;
        let format = match layout.format.sample_type {
            SampleType::U8 => AudioSampleFormat::U8,
            SampleType::S16 => AudioSampleFormat::S16,
            SampleType::S32 => AudioSampleFormat::S32,
            SampleType::F32 => AudioSampleFormat::F32,
        };
        let info = AudioDataInfo {
            format,
            sample_rate: self.sample_rate as f32,
            number_of_channels: self.channels,
            number_of_frames: u32::try_from(layout.frames).map_err(|_| PcmDecodeError)?,
            timestamp: chunk.timestamp,
        };
        Ok(Some(AudioDataClonePayload { info, bytes }))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmDecodeError;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoded_chunk::ChunkType;

    fn decoder(name: &str) -> Option<PcmDecoder> {
        PcmDecoder::new(&name.encode_utf16().collect::<Vec<_>>(), 48000, 2)
    }

    fn chunk(bytes: Vec<u8>) -> ChunkClonePayload {
        ChunkClonePayload {
            kind: ChunkType::Key,
            timestamp: -730,
            duration: Some(9100),
            bytes,
        }
    }

    #[test]
    fn exact_labels_select_the_decoded_sample_format() {
        use AudioSampleFormat::*;
        for (name, width, format) in [
            ("pcm-u8", 1, U8),
            ("pcm-s16", 2, S16),
            ("pcm-s24", 3, S32),
            ("pcm-s32", 4, S32),
            ("pcm-f32", 4, F32),
            ("alaw", 1, S16),
            ("ulaw", 1, S16),
        ] {
            let frame = decoder(name)
                .unwrap()
                .decode(chunk(vec![0; 4 * width]))
                .unwrap()
                .unwrap();
            assert_eq!(frame.info.format, format);
            assert_eq!(frame.info.number_of_frames, 2);
            assert_eq!(frame.info.number_of_channels, 2);
            assert_eq!(frame.info.timestamp, -730);
            assert_eq!(frame.info.sample_rate, 48000.0);
            assert_eq!(frame.info.required_size(), Some(frame.bytes.len()));
        }
        for label in ["PCM-s16", " pcm-u8", "pcm-s16le", "alaw\0"] {
            assert!(decoder(label).is_none());
        }
    }

    #[test]
    fn distinguish_empty_input_from_incomplete_stereo_frames() {
        let codec = "pcm-s24".encode_utf16().collect::<Vec<_>>();
        assert!(PcmDecoder::new(&codec, 0, 2).is_none());
        assert!(PcmDecoder::new(&codec, 48000, 0).is_none());
        let decoder = decoder("pcm-s24").unwrap();
        assert!(decoder.decode(chunk(vec![])).unwrap().is_none());
        assert!(decoder.decode(chunk(vec![0; 9])).is_err());
        let frame = decoder
            .decode(chunk(vec![0, 0, 128, 255, 255, 127]))
            .unwrap()
            .unwrap();
        assert_eq!(
            frame.bytes,
            [i32::MIN.to_ne_bytes(), 0x7fffff00_i32.to_ne_bytes()].concat()
        );
    }
}
