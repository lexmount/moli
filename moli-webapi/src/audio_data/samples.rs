use std::cell::Cell;

use super::{AudioDataInfo, CopyOptions};
use moli_webidl as webidl;

#[derive(Clone, Copy, Debug, Eq, PartialEq, webidl::WebIdlEnum)]
#[webidl(name = "AudioSampleFormat")]
#[repr(u32)]
pub enum AudioSampleFormat {
    #[webidl(token = "u8")]
    U8,
    #[webidl(token = "s16")]
    S16,
    #[webidl(token = "s32")]
    S32,
    #[webidl(token = "f32")]
    F32,
    #[webidl(token = "u8-planar")]
    U8Planar,
    #[webidl(token = "s16-planar")]
    S16Planar,
    #[webidl(token = "s32-planar")]
    S32Planar,
    #[webidl(token = "f32-planar")]
    F32Planar,
}

impl AudioSampleFormat {
    pub fn from_wire_code(code: u32) -> Option<Self> {
        const FORMATS: [AudioSampleFormat; 8] = [
            AudioSampleFormat::U8,
            AudioSampleFormat::S16,
            AudioSampleFormat::S32,
            AudioSampleFormat::F32,
            AudioSampleFormat::U8Planar,
            AudioSampleFormat::S16Planar,
            AudioSampleFormat::S32Planar,
            AudioSampleFormat::F32Planar,
        ];
        FORMATS.get(code as usize).copied()
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::S16 => "s16",
            Self::S32 => "s32",
            Self::F32 => "f32",
            Self::U8Planar => "u8-planar",
            Self::S16Planar => "s16-planar",
            Self::S32Planar => "s32-planar",
            Self::F32Planar => "f32-planar",
        }
    }

    pub(super) fn sample_type(self) -> SampleType {
        match self {
            Self::U8 | Self::U8Planar => SampleType::U8,
            Self::S16 | Self::S16Planar => SampleType::S16,
            Self::S32 | Self::S32Planar => SampleType::S32,
            Self::F32 | Self::F32Planar => SampleType::F32,
        }
    }

    fn is_planar(self) -> bool {
        matches!(
            self,
            Self::U8Planar | Self::S16Planar | Self::S32Planar | Self::F32Planar
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SampleType {
    U8,
    S16,
    S32,
    F32,
}

impl SampleType {
    pub(super) fn size(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::S16 => 2,
            Self::S32 | Self::F32 => 4,
        }
    }

    fn normalized(self, bytes: &[Cell<u8>]) -> f64 {
        match self {
            Self::U8 => (f64::from(bytes[0].get()) - 128.0) / 128.0,
            Self::S16 => {
                f64::from(i16::from_ne_bytes(std::array::from_fn(|i| bytes[i].get()))) / 32768.0
            }
            Self::S32 => {
                f64::from(i32::from_ne_bytes(std::array::from_fn(|i| bytes[i].get())))
                    / 2147483648.0
            }
            Self::F32 => f64::from(f32::from_ne_bytes(std::array::from_fn(|i| bytes[i].get()))),
        }
    }

    fn append_normalized(self, sample: f64, dest: &mut Vec<u8>) {
        // Float NaNs map to silence when converted to integer PCM. Rust integer
        // casts saturate values outside the destination's sample interval.
        let sample = if sample.is_nan() { 0.0 } else { sample };
        match self {
            Self::U8 => dest.push((sample * 128.0 + 128.0).floor() as u8),
            Self::S16 => dest.extend(((sample * 32768.0).floor() as i16).to_ne_bytes()),
            Self::S32 => dest.extend(((sample * 2147483648.0).floor() as i32).to_ne_bytes()),
            Self::F32 => dest.extend((sample as f32).to_ne_bytes()),
        }
    }
}

pub(super) struct CopyPlan {
    format: AudioSampleFormat,
    plane_index: usize,
    frame_offset: usize,
    frame_count: usize,
    pub(super) size: usize,
}

impl CopyPlan {
    pub(super) fn new(info: AudioDataInfo, options: CopyOptions) -> Option<Self> {
        let format = options.format.unwrap_or(info.format);
        let planes = if format.is_planar() {
            info.number_of_channels
        } else {
            1
        };
        if options.plane_index >= planes || options.frame_offset >= info.number_of_frames {
            return None;
        }
        let available = info.number_of_frames - options.frame_offset;
        let frame_count = options.frame_count.unwrap_or(available);
        if frame_count > available {
            return None;
        }
        let samples_per_frame = if format.is_planar() {
            1
        } else {
            info.number_of_channels as usize
        };
        Some(Self {
            format,
            plane_index: options.plane_index as usize,
            frame_offset: options.frame_offset as usize,
            frame_count: frame_count as usize,
            size: (frame_count as usize)
                .checked_mul(samples_per_frame)?
                .checked_mul(format.sample_type().size())?,
        })
    }

    pub(super) fn copy_samples(self, info: AudioDataInfo, source: &[Cell<u8>]) -> Vec<u8> {
        let frames = info.number_of_frames as usize;
        let channels = info.number_of_channels as usize;
        let source_type = info.format.sample_type();
        let source_size = source_type.size();
        let dest_type = self.format.sample_type();
        let offset_of = |frame, channel| {
            let index = if info.format.is_planar() {
                channel * frames + frame
            } else {
                frame * channels + channel
            };
            index * source_size
        };

        if self.format == info.format {
            let start = offset_of(self.frame_offset, self.plane_index);
            return source[start..start + self.size]
                .iter()
                .map(Cell::get)
                .collect();
        }

        let mut dest = Vec::with_capacity(self.size);
        let output_channels = if self.format.is_planar() {
            self.plane_index..self.plane_index + 1
        } else {
            0..channels
        };
        for frame in self.frame_offset..self.frame_offset + self.frame_count {
            for channel in output_channels.clone() {
                let start = offset_of(frame, channel);
                let bytes = &source[start..start + source_size];
                if source_type == dest_type {
                    dest.extend(bytes.iter().map(Cell::get));
                } else {
                    dest_type.append_normalized(source_type.normalized(bytes), &mut dest);
                }
            }
        }
        dest
    }
}
