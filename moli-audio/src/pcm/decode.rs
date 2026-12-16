use super::{Format, Layout, SampleType};

/// Wire encoding of an interleaved chunk. Multi-byte samples are little endian.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    U8,
    S16,
    S24,
    S32,
    F32,
    ALaw,
    MuLaw,
}

impl Encoding {
    /// Returns the native layout and its sample bytes. Empty or partial
    /// frames and unrepresentable layouts have no decoded value.
    pub fn decode(self, channels: usize, bytes: Vec<u8>) -> Option<(Layout, Vec<u8>)> {
        let (sample_bytes, sample_type) = match self {
            Self::U8 => (1, SampleType::U8),
            Self::S16 => (2, SampleType::S16),
            Self::S24 => (3, SampleType::S32),
            Self::S32 => (4, SampleType::S32),
            Self::F32 => (4, SampleType::F32),
            Self::ALaw | Self::MuLaw => (1, SampleType::S16),
        };
        let stride = channels.checked_mul(sample_bytes)?;
        if stride == 0 || !bytes.len().is_multiple_of(stride) {
            return None;
        }
        let layout = Layout {
            format: Format {
                sample_type,
                planar: false,
            },
            frames: bytes.len() / stride,
            channels,
        };
        let size = layout.byte_len()?;
        if size > isize::MAX as usize {
            return None;
        }
        let bytes = match self {
            Self::ALaw => bytes
                .into_iter()
                .flat_map(|code| alaw(code).to_ne_bytes())
                .collect(),
            Self::MuLaw => bytes
                .into_iter()
                .flat_map(|code| mulaw(code).to_ne_bytes())
                .collect(),
            // Widen signed samples with the same full-scale range in the output format.
            Self::S24 => bytes
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|&[low, middle, high]| {
                    i32::from_le_bytes([0, low, middle, high]).to_ne_bytes()
                })
                .collect(),
            _ => {
                let mut bytes = bytes;
                if cfg!(target_endian = "big") && sample_bytes > 1 {
                    for sample in bytes.chunks_exact_mut(sample_bytes) {
                        sample.reverse();
                    }
                }
                bytes
            }
        };

        debug_assert_eq!(bytes.len(), size);
        Some((layout, bytes))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_width_chunks_reuse_storage_and_keep_float_bits() {
        for (encoding, sample_type, wire, native) in [
            (Encoding::U8, SampleType::U8, vec![0, 255], vec![0, 255]),
            (
                Encoding::S16,
                SampleType::S16,
                vec![0, 128, 255, 127],
                [i16::MIN, i16::MAX]
                    .into_iter()
                    .flat_map(i16::to_ne_bytes)
                    .collect(),
            ),
            (
                Encoding::S32,
                SampleType::S32,
                vec![0, 0, 0, 128, 255, 255, 255, 127],
                [i32::MIN, i32::MAX]
                    .into_iter()
                    .flat_map(i32::to_ne_bytes)
                    .collect(),
            ),
            (
                Encoding::F32,
                SampleType::F32,
                vec![0, 0, 0, 128, 1, 0, 192, 127],
                [0x80000000_u32, 0x7fc00001]
                    .into_iter()
                    .flat_map(u32::to_ne_bytes)
                    .collect(),
            ),
        ] {
            let allocation = wire.as_ptr();
            let (layout, samples) = encoding.decode(2, wire).unwrap();
            assert_eq!(samples.as_ptr(), allocation);
            assert_eq!(
                layout.format,
                Format {
                    sample_type,
                    planar: false
                }
            );
            assert_eq!((layout.frames, layout.channels), (1, 2));
            assert_eq!(samples, native);
        }
    }

    #[test]
    fn packed_samples_expand_to_full_scale_in_channel_order() {
        let (layout, samples) = Encoding::S24
            .decode(2, vec![0, 0, 128, 255, 255, 127, 255, 255, 255, 1, 0, 0])
            .unwrap();
        assert_eq!((layout.frames, layout.channels), (2, 2));
        assert_eq!(layout.format.sample_type, SampleType::S32);
        assert_eq!(
            samples,
            [i32::MIN, 0x7fffff00, -256, 256]
                .into_iter()
                .flat_map(i32::to_ne_bytes)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn g711_silence_and_both_polarities() {
        for (encoding, codes, values) in [
            (
                Encoding::ALaw,
                [0xd5, 0x55, 0xaa, 0x2a],
                [8, -8, 32256, -32256],
            ),
            (
                Encoding::MuLaw,
                [0xff, 0x7f, 0x80, 0x00],
                [0, 0, 32124, -32124],
            ),
        ] {
            let (layout, samples) = encoding.decode(1, codes.to_vec()).unwrap();
            assert_eq!(layout.frames, 4);
            assert_eq!(layout.format.sample_type, SampleType::S16);
            assert_eq!(
                samples,
                values
                    .into_iter()
                    .flat_map(i16::to_ne_bytes)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn only_complete_nonempty_frames_are_decodable() {
        assert!(Encoding::S24.decode(2, vec![1, 2, 3]).is_none());
        assert!(Encoding::F32.decode(usize::MAX, vec![0; 4]).is_none());
        assert!(Encoding::S16.decode(0, vec![0; 2]).is_none());
        assert!(Encoding::MuLaw.decode(1, vec![]).is_none());
    }
}
