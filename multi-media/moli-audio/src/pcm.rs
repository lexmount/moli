//! Native-endian PCM layouts and sample conversion.

use std::cell::Cell;

mod decode;
pub use decode::Encoding;

/// Linear interpolation for a fractional PCM frame position.
pub fn interpolate(a: f32, b: f32, fraction: f64) -> f32 {
    a + (b - a) * fraction as f32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub sample_type: SampleType,
    pub planar: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleType {
    U8,
    S16,
    S32,
    F32,
}

impl SampleType {
    fn size(self) -> usize {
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

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub format: Format,
    pub frames: usize,
    pub channels: usize,
}

impl Layout {
    pub fn byte_len(self) -> Option<usize> {
        if self.frames == 0 || self.channels == 0 {
            return None;
        }
        self.frames
            .checked_mul(self.channels)?
            .checked_mul(self.format.sample_type.size())
    }
}

/// A checked frame range in one plane of a destination PCM layout.
pub struct CopyPlan {
    source: Layout,
    format: Format,
    plane_index: usize,
    frame_offset: usize,
    frame_count: usize,
    size: usize,
}

impl CopyPlan {
    pub fn new(
        source: Layout,
        format: Format,
        plane_index: usize,
        frame_offset: usize,
        frame_count: Option<usize>,
    ) -> Option<Self> {
        source.byte_len()?;
        let planes = if format.planar { source.channels } else { 1 };
        if plane_index >= planes || frame_offset >= source.frames {
            return None;
        }
        let available = source.frames - frame_offset;
        let frame_count = frame_count.unwrap_or(available);
        if frame_count > available {
            return None;
        }
        let samples_per_frame = if format.planar { 1 } else { source.channels };
        Some(Self {
            source,
            format,
            plane_index,
            frame_offset,
            frame_count,
            size: frame_count
                .checked_mul(samples_per_frame)?
                .checked_mul(format.sample_type.size())?,
        })
    }

    pub fn byte_len(&self) -> usize {
        self.size
    }

    pub fn copy_samples(self, source: &[Cell<u8>]) -> Option<Vec<u8>> {
        if source.len() < self.source.byte_len()? {
            return None;
        }
        let Layout {
            format: source_format,
            frames,
            channels,
        } = self.source;
        let source_type = source_format.sample_type;
        let source_size = source_type.size();
        let dest_type = self.format.sample_type;
        let offset_of = |frame, channel| {
            let index = if source_format.planar {
                channel * frames + frame
            } else {
                frame * channels + channel
            };
            index * source_size
        };

        if self.format == source_format {
            let start = offset_of(self.frame_offset, self.plane_index);
            return Some(
                source[start..start + self.size]
                    .iter()
                    .map(Cell::get)
                    .collect(),
            );
        }

        let mut dest = Vec::with_capacity(self.size);
        let output_channels = if self.format.planar {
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
        Some(dest)
    }
}
