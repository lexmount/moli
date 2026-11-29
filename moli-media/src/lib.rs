//! DOM-neutral video resources and timestamp-selected software video frames.
//!
//! Only compressed packets and the current decoded frame are retained. Seeking
//! backwards resets the codec and replays its reference frames, rather than
//! returning a cached first frame for every playback position.

use matroska_demuxer::{Frame, MatroskaFile, TrackType};
use shiguredo_libvpx::{Decoder, DecoderCodec, DecoderConfig};
use std::{io::Cursor, sync::Arc};

pub use matroska_demuxer::{MatrixCoefficients, Primaries, Range, TransferCharacteristics};

mod av1;
mod metadata;
mod mp4;
pub use metadata::{AudioMetadataError, ogg_vorbis_duration};

pub const MAX_ENCODED_VIDEO_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_VIDEO_FRAME_PIXELS: usize = 16 * 1024 * 1024;
const MAX_VIDEO_PACKETS: usize = 100_000;

#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    #[error("the media resource exceeds the video allocation limit")]
    Limit,
    #[error("unsupported video codec or pixel format")]
    Unsupported,
    #[error("the video contains no displayable frame")]
    Empty,
    #[error("video decoding was cancelled")]
    Cancelled,
    #[error("invalid WebM resource: {0}")]
    Container(#[from] matroska_demuxer::DemuxError),
    #[error("invalid MP4 resource")]
    InvalidMp4,
    #[error("video decode failed: {0}")]
    Decode(#[from] shiguredo_libvpx::Error),
    #[error("AV1 decoder returned {0}")]
    Av1Decode(i32),
}

/// Native resource owners can cancel work and account retained codec storage
/// without passing DOM state or VM handles into the decoder.
pub trait VideoDecodeControl {
    fn is_cancelled(&self) -> bool;
    fn admit_retained_bytes(&mut self, bytes: usize) -> Result<(), VideoError>;
}

struct UnmanagedControl;
impl VideoDecodeControl for UnmanagedControl {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn admit_retained_bytes(&mut self, _: usize) -> Result<(), VideoError> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VideoColorSpace {
    pub matrix: MatrixCoefficients,
    pub primaries: Primaries,
    pub transfer: TransferCharacteristics,
    pub full_range: Option<bool>,
    pub profile_known: bool,
}

impl VideoColorSpace {
    fn from_cicp(matrix: u64, primaries: u64, transfer: u64, full_range: Option<bool>) -> Self {
        let matrix = MatrixCoefficients::from(matrix);
        let primaries = Primaries::from(primaries);
        let transfer = TransferCharacteristics::from(transfer);
        Self {
            matrix,
            primaries,
            transfer,
            full_range,
            profile_known: primaries != Primaries::Unknown
                || transfer != TransferCharacteristics::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VideoMetadata {
    pub width: u32,
    pub height: u32,
    pub duration: Option<f64>,
    pub color_space: VideoColorSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromaSubsampling {
    Yuv420,
    Yuv422,
    Yuv444,
}

#[derive(Debug)]
pub struct DecodedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp: f64,
    pub color_space: VideoColorSpace,
    pub chroma_subsampling: ChromaSubsampling,
    pub bit_depth: u8,
    /// Dense Y, U and V planes with rounded-up chroma dimensions. Samples wider
    /// than eight bits are stored in little-endian u16s.
    pub bytes: Vec<u8>,
}

impl DecodedVideoFrame {
    pub fn timestamp_micros(&self) -> i64 {
        (self.timestamp * 1_000_000.0).round() as i64
    }
}

struct Packet {
    timestamp: f64,
    invisible: bool,
    bytes: Vec<u8>,
}

enum VideoCodec {
    Vpx(DecoderCodec),
    Av1(Vec<u8>),
}

impl VideoCodec {
    fn frame_reserve(&self, padded_pixels: usize) -> usize {
        match self {
            Self::Vpx(_) => padded_pixels.saturating_mul(24),
            // Up to 12 decoded/working pictures, at six bytes per 12-bit 4:4:4 pixel.
            Self::Av1(configuration) => padded_pixels
                .saturating_mul(72)
                .saturating_add(configuration.capacity()),
        }
    }

    fn decoder(
        &self,
        metadata: VideoMetadata,
        padded_pixels: usize,
    ) -> Result<PacketDecoder, VideoError> {
        match self {
            Self::Vpx(codec) => Ok(PacketDecoder::Vpx(new_decoder(*codec, padded_pixels)?)),
            Self::Av1(configuration) => Ok(PacketDecoder::Av1(av1::Av1Decoder::new(
                metadata.width,
                metadata.height,
                configuration,
            )?)),
        }
    }
}

enum PacketDecoder {
    Vpx(Decoder),
    Av1(av1::Av1Decoder),
}

#[derive(Clone, Copy)]
pub enum VideoContainer {
    Webm,
    Mp4,
}

pub fn software_video_container(bytes: &[u8]) -> Option<VideoContainer> {
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Some(VideoContainer::Webm);
    }
    mp4::has_software_video(bytes).then_some(VideoContainer::Mp4)
}

pub struct VideoSource {
    metadata: VideoMetadata,
    codec: VideoCodec,
    packets: Vec<Packet>,
    decoder: PacketDecoder,
    presentation_order: Vec<usize>,
    next_packet: usize,
    selected_packet: Option<usize>,
    frame: Option<Arc<DecodedVideoFrame>>,
    retained_packet_bytes: usize,
    largest_padded_frame_pixels: usize,
}

impl VideoSource {
    pub fn open(bytes: &[u8]) -> Result<Self, VideoError> {
        Self::open_with_control(bytes, &mut UnmanagedControl)
    }

    pub fn open_with_control(
        bytes: &[u8],
        control: &mut impl VideoDecodeControl,
    ) -> Result<Self, VideoError> {
        if control.is_cancelled() {
            return Err(VideoError::Cancelled);
        }
        if bytes.len() > MAX_ENCODED_VIDEO_BYTES {
            return Err(VideoError::Limit);
        }
        let container = software_video_container(bytes).ok_or(VideoError::Unsupported)?;
        Self::open_container_with_control(container, bytes, control)
    }

    pub fn open_container_with_control(
        container: VideoContainer,
        bytes: &[u8],
        control: &mut impl VideoDecodeControl,
    ) -> Result<Self, VideoError> {
        if control.is_cancelled() {
            return Err(VideoError::Cancelled);
        }
        if bytes.len() > MAX_ENCODED_VIDEO_BYTES {
            return Err(VideoError::Limit);
        }
        match container {
            VideoContainer::Webm => Self::open_webm(bytes, control),
            VideoContainer::Mp4 => mp4::open(bytes, control),
        }
    }

    fn open_webm(bytes: &[u8], control: &mut impl VideoDecodeControl) -> Result<Self, VideoError> {
        let mut container = MatroskaFile::open(Cursor::new(bytes))?;
        let track = container
            .tracks()
            .iter()
            .find(|track| track.track_type() == TrackType::Video && track.flag_enabled())
            .ok_or(VideoError::Unsupported)?;
        if track
            .content_encodings()
            .is_some_and(|encodings| !encodings.is_empty())
        {
            return Err(VideoError::Unsupported);
        }
        let codec = match track.codec_id() {
            "V_VP8" => DecoderCodec::Vp8,
            "V_VP9" => DecoderCodec::Vp9,
            _ => return Err(VideoError::Unsupported),
        };
        let track_number = track.track_number().get();
        let video = track.video().ok_or(VideoError::Unsupported)?;
        if video.alpha_mode().is_some_and(|mode| mode != 0) {
            return Err(VideoError::Unsupported);
        }
        let width = u32::try_from(video.pixel_width().get()).map_err(|_| VideoError::Limit)?;
        let height = u32::try_from(video.pixel_height().get()).map_err(|_| VideoError::Limit)?;
        checked_pixels(width, height)?;
        let largest_padded_frame_pixels = padded_frame_pixels(width, height)?;
        let frame_reserve = largest_padded_frame_pixels.saturating_mul(24);
        control.admit_retained_bytes(frame_reserve)?;
        let color = video.colour();
        let color_space = VideoColorSpace {
            matrix: color
                .and_then(|color| color.matrix_coefficients())
                .unwrap_or(MatrixCoefficients::Smpte170),
            primaries: color
                .and_then(|color| color.primaries())
                .unwrap_or(Primaries::Smpte170),
            transfer: color
                .and_then(|color| color.transfer_characteristics())
                .unwrap_or(TransferCharacteristics::Bt709),
            full_range: match color.and_then(|color| color.range()) {
                Some(Range::Full) => Some(true),
                Some(Range::Broadcast) => Some(false),
                _ => None,
            },
            profile_known: color.is_some_and(|color| {
                color
                    .primaries()
                    .is_some_and(|value| value != Primaries::Unknown)
                    || color
                        .transfer_characteristics()
                        .is_some_and(|value| value != TransferCharacteristics::Unknown)
            }),
        };
        let scale = container.info().timestamp_scale().get() as f64 / 1_000_000_000.0;
        let duration = container
            .info()
            .duration()
            .map(|duration| duration * scale)
            .filter(|duration| duration.is_finite() && *duration >= 0.0);
        let mut packets = Vec::new();
        let mut frame = Frame::default();
        let mut retained = 0usize;
        while container.next_frame(&mut frame)? {
            if control.is_cancelled() {
                return Err(VideoError::Cancelled);
            }
            if frame.track != track_number {
                continue;
            }
            retained = retained
                .checked_add(frame.data.len())
                .ok_or(VideoError::Limit)?;
            if retained > MAX_ENCODED_VIDEO_BYTES || packets.len() >= MAX_VIDEO_PACKETS {
                return Err(VideoError::Limit);
            }
            packets.push(Packet {
                timestamp: frame.timestamp as f64 * scale,
                invisible: frame.is_invisible
                    || (codec == DecoderCodec::Vp8
                        && frame.data.first().is_some_and(|byte| byte & 0x10 == 0)),
                bytes: std::mem::take(&mut frame.data),
            });
            let packet_storage = packets
                .capacity()
                .saturating_mul(std::mem::size_of::<Packet>());
            control.admit_retained_bytes(
                frame_reserve
                    .saturating_add(retained)
                    .saturating_add(packet_storage),
            )?;
        }
        let metadata = VideoMetadata {
            width,
            height,
            duration,
            color_space,
        };
        Self::from_packets(metadata, VideoCodec::Vpx(codec), packets, retained, control)
    }

    fn from_packets(
        metadata: VideoMetadata,
        codec: VideoCodec,
        packets: Vec<Packet>,
        encoded_bytes: usize,
        control: &mut impl VideoDecodeControl,
    ) -> Result<Self, VideoError> {
        if control.is_cancelled() {
            return Err(VideoError::Cancelled);
        }
        let largest_padded_frame_pixels = padded_frame_pixels(metadata.width, metadata.height)?;
        let mut presentation_order: Vec<_> = packets
            .iter()
            .enumerate()
            .filter_map(|(index, packet)| (!packet.invisible).then_some(index))
            .collect();
        if presentation_order.is_empty() {
            return Err(VideoError::Empty);
        }
        presentation_order.sort_unstable_by(|&left, &right| {
            packets[left]
                .timestamp
                .total_cmp(&packets[right].timestamp)
                .then(left.cmp(&right))
        });
        let retained_packet_bytes = encoded_bytes
            .saturating_add(packets.capacity() * std::mem::size_of::<Packet>())
            .saturating_add(presentation_order.capacity() * std::mem::size_of::<usize>());
        control.admit_retained_bytes(
            retained_packet_bytes.saturating_add(codec.frame_reserve(largest_padded_frame_pixels)),
        )?;
        let decoder = codec.decoder(metadata, largest_padded_frame_pixels)?;
        let mut resource = Self {
            metadata,
            codec,
            packets,
            decoder,
            presentation_order,
            next_packet: 0,
            selected_packet: None,
            frame: None,
            retained_packet_bytes,
            largest_padded_frame_pixels,
        };
        resource.frame_at_with_control(0.0, control)?;
        Ok(resource)
    }

    pub fn metadata(&self) -> VideoMetadata {
        self.metadata
    }

    /// Compressed packets plus the output and codec reference-frame allowance.
    pub fn retained_bytes(&self) -> usize {
        self.retained_packet_bytes
            .saturating_add(self.codec.frame_reserve(self.largest_padded_frame_pixels))
    }

    pub fn frame_at(&mut self, seconds: f64) -> Result<Arc<DecodedVideoFrame>, VideoError> {
        self.frame_at_with_control(seconds, &mut UnmanagedControl)
    }

    pub fn current_frame(&self) -> Option<Arc<DecodedVideoFrame>> {
        self.frame.clone()
    }

    pub fn frame_at_with_control(
        &mut self,
        seconds: f64,
        control: &mut impl VideoDecodeControl,
    ) -> Result<Arc<DecodedVideoFrame>, VideoError> {
        if control.is_cancelled() {
            return Err(VideoError::Cancelled);
        }
        control.admit_retained_bytes(self.retained_bytes())?;
        let seconds = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        let presentation_index = self
            .presentation_order
            .partition_point(|&index| self.packets[index].timestamp <= seconds)
            .saturating_sub(1);
        let target = self.presentation_order[presentation_index];
        let timestamp = self.packets[target].timestamp.max(0.0);
        if self.selected_packet == Some(target) {
            return self.frame.clone().ok_or(VideoError::Empty);
        }
        if target < self.next_packet
            || self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.timestamp > timestamp)
        {
            self.decoder = self
                .codec
                .decoder(self.metadata, self.largest_padded_frame_pixels)?;
            self.next_packet = 0;
            self.selected_packet = None;
            self.frame = None;
        }
        while self.next_packet <= target {
            if control.is_cancelled() {
                return Err(VideoError::Cancelled);
            }
            let packet = &self.packets[self.next_packet];
            // Ask the codec to inspect independently decodable headers before
            // allocating native storage. VP9 additionally uses bounded buffers.
            if let VideoCodec::Vpx(codec) = &self.codec
                && let Some((width, height)) =
                    Decoder::peek_stream_dimensions(*codec, &packet.bytes)
            {
                checked_pixels(width, height)?;
                self.largest_padded_frame_pixels = self
                    .largest_padded_frame_pixels
                    .max(padded_frame_pixels(width, height)?);
                control.admit_retained_bytes(self.retained_bytes())?;
                let PacketDecoder::Vpx(decoder) = &mut self.decoder else {
                    unreachable!("the decoder matches the source codec");
                };
                decoder
                    .increase_max_frame_bytes(self.largest_padded_frame_pixels.saturating_mul(4));
            }
            if matches!(&self.codec, VideoCodec::Av1(_)) {
                // The AV1 decoder owns its compressed input while it consumes a sample.
                control.admit_retained_bytes(
                    self.retained_bytes().saturating_add(packet.bytes.len()),
                )?;
            }
            if control.is_cancelled() {
                return Err(VideoError::Cancelled);
            }
            let time = packet.timestamp.max(0.0);
            let copy = !packet.invisible
                && packet.timestamp <= self.packets[target].timestamp
                && self
                    .frame
                    .as_ref()
                    .is_none_or(|frame| frame.timestamp <= time);
            let frame = match &mut self.decoder {
                PacketDecoder::Vpx(decoder) => {
                    decoder.decode(&packet.bytes)?;
                    let mut latest = None;
                    while let Some(frame) = decoder.next_frame()? {
                        if copy {
                            latest = Some(copy_frame(&frame, time, self.metadata.color_space)?);
                        }
                    }
                    latest
                }
                PacketDecoder::Av1(decoder) => {
                    decoder.decode(&packet.bytes, time, self.metadata.color_space, copy)?
                }
            };
            if let Some(frame) = frame {
                self.largest_padded_frame_pixels = self
                    .largest_padded_frame_pixels
                    .max(padded_frame_pixels(frame.width, frame.height)?);
                control.admit_retained_bytes(self.retained_bytes())?;
                self.frame = Some(Arc::new(frame));
            }
            self.next_packet += 1;
        }
        self.selected_packet = Some(target);
        self.frame.clone().ok_or(VideoError::Empty)
    }
}

pub type WebmVideo = VideoSource;

fn checked_pixels(width: u32, height: u32) -> Result<usize, VideoError> {
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or(VideoError::Limit)?;
    if width == 0 || height == 0 || pixels > MAX_VIDEO_FRAME_PIXELS {
        return Err(VideoError::Limit);
    }
    Ok(pixels)
}

fn padded_frame_pixels(width: u32, height: u32) -> Result<usize, VideoError> {
    checked_pixels(width, height)?;
    let width = (width as usize)
        .checked_add(128)
        .ok_or(VideoError::Limit)?
        .div_ceil(64)
        * 64;
    let height = (height as usize)
        .checked_add(128)
        .ok_or(VideoError::Limit)?
        .div_ceil(64)
        * 64;
    width.checked_mul(height).ok_or(VideoError::Limit)
}

fn new_decoder(codec: DecoderCodec, padded_pixels: usize) -> Result<Decoder, VideoError> {
    Ok(Decoder::new_with_max_frame_bytes(
        DecoderConfig::new(codec),
        padded_pixels.saturating_mul(4),
    )?)
}

fn copy_frame(
    frame: &shiguredo_libvpx::DecodedFrame<'_>,
    timestamp: f64,
    mut color_space: VideoColorSpace,
) -> Result<DecodedVideoFrame, VideoError> {
    if frame.is_high_depth() {
        return Err(VideoError::Unsupported);
    }
    let width = u32::try_from(frame.width()).map_err(|_| VideoError::Limit)?;
    let height = u32::try_from(frame.height()).map_err(|_| VideoError::Limit)?;
    let pixels = checked_pixels(width, height)?;
    let cw = width.div_ceil(2) as usize;
    let ch = height.div_ceil(2) as usize;
    let size = pixels.checked_add(cw * ch * 2).ok_or(VideoError::Limit)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| VideoError::Limit)?;
    for (plane, stride, width, height) in [
        (
            frame.y_plane(),
            frame.y_stride(),
            width as usize,
            height as usize,
        ),
        (frame.u_plane(), frame.u_stride(), cw, ch),
        (frame.v_plane(), frame.v_stride(), cw, ch),
    ] {
        for row in plane.chunks(stride).take(height) {
            bytes.extend_from_slice(row.get(..width).ok_or(VideoError::Unsupported)?);
        }
    }
    if bytes.len() != size {
        return Err(VideoError::Unsupported);
    }
    color_space.full_range = color_space.full_range.or(Some(frame.full_range()));
    if !color_space.profile_known {
        match frame.color_space() {
            1 | 3 => {
                color_space.matrix = MatrixCoefficients::Smpte170;
                color_space.primaries = Primaries::Smpte170;
                color_space.transfer = TransferCharacteristics::Smpte170;
                color_space.profile_known = true;
            }
            2 => {
                color_space.matrix = MatrixCoefficients::Bt709;
                color_space.primaries = Primaries::Bt709;
                color_space.transfer = TransferCharacteristics::Bt709;
                color_space.profile_known = true;
            }
            5 => {
                color_space.matrix = MatrixCoefficients::Bt2020Ncl;
                color_space.primaries = Primaries::Bt2020;
                color_space.transfer = TransferCharacteristics::Bt709;
                color_space.profile_known = true;
            }
            _ => {}
        }
    }
    Ok(DecodedVideoFrame {
        width,
        height,
        timestamp,
        color_space,
        chroma_subsampling: ChromaSubsampling::Yuv420,
        bit_depth: 8,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webm_frame_source_decodes_owned_planes_and_reuses_the_current_frame() {
        let mut source = WebmVideo::open(include_bytes!("../tests/fixtures/pattern.webm")).unwrap();
        let metadata = source.metadata();
        assert_eq!((metadata.width, metadata.height), (20, 20));
        let first = source.frame_at(0.0).unwrap();
        assert_eq!(
            (first.width, first.height, first.bytes.len()),
            (20, 20, 600)
        );
        assert_ne!(first.bytes[5 * 20 + 5], first.bytes[5 * 20 + 15]);
        assert!(Arc::ptr_eq(&first, &source.frame_at(0.0).unwrap()));
    }

    #[test]
    fn seeking_replays_codec_references_and_preserves_old_snapshots() {
        let mut source = WebmVideo::open(include_bytes!("../tests/fixtures/movie_5.webm")).unwrap();
        let first = source.frame_at(0.0).unwrap();
        let bytes = first.bytes.clone();
        let later = source.frame_at(2.5).unwrap();
        assert!(later.timestamp <= 2.5 && later.timestamp > 2.0);
        assert_ne!(first.bytes, later.bytes);
        let rewound = source.frame_at(0.0).unwrap();
        assert_eq!(rewound.bytes, bytes);
        assert_eq!(first.bytes, bytes);
    }

    #[test]
    fn truncated_or_oversized_container_elements_are_errors() {
        let bytes = include_bytes!("../tests/fixtures/pattern.webm");
        for size in [0, 1, 4, 20, 40] {
            assert!(WebmVideo::open(&bytes[..size]).is_err());
        }
        assert!(WebmVideo::open(&[0x1a, 0x45, 0xdf, 0xa3, 0x01, 0, 0, 0, 0, 0, 0, 1]).is_err());
    }

    #[test]
    fn vp9_display_frames_follow_container_timestamps_and_remain_owned() {
        let mut source =
            WebmVideo::open(include_bytes!("../tests/fixtures/three-frames-vp9.webm")).unwrap();
        assert_eq!(
            (source.metadata().width, source.metadata().height),
            (16, 16)
        );
        let first = source.frame_at(0.0).unwrap();
        for (time, luma) in [(0.0, 16), (1.0, 128), (2.0, 235)] {
            let frame = source.frame_at(time).unwrap();
            assert_eq!(frame.timestamp, time);
            assert!(frame.bytes[..256].iter().all(|sample| *sample == luma));
            assert!(frame.bytes[256..].iter().all(|sample| *sample == 128));
        }
        assert!(first.bytes[..256].iter().all(|sample| *sample == 16));
        assert_eq!(source.frame_at(0.0).unwrap().bytes, first.bytes);
    }

    #[test]
    fn vp9_mp4_uses_sample_times_and_replays_references_on_seek() {
        let mut source = VideoSource::open(include_bytes!("../tests/fixtures/vp9.mp4")).unwrap();
        assert_eq!(source.metadata().duration, Some(1.0));
        let first = source.frame_at(0.0).unwrap();
        assert_eq!(
            (first.width, first.height, first.timestamp),
            (320, 240, 0.0)
        );
        let later = source.frame_at(0.54).unwrap();
        assert_eq!(later.timestamp, 0.5);
        assert_ne!(later.bytes, first.bytes);
        assert!(Arc::ptr_eq(&later, &source.frame_at(0.58).unwrap()));
        assert_eq!(source.frame_at(0.0).unwrap().bytes, first.bytes);
    }

    #[test]
    fn av1_mp4_keeps_the_identity_matrix_and_full_resolution_planes() {
        let mut source =
            VideoSource::open(include_bytes!("../tests/fixtures/four-colors.mp4")).unwrap();
        let frame = source.frame_at(0.0).unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.timestamp),
            (320, 240, 0.0)
        );
        assert_eq!(
            (frame.chroma_subsampling, frame.bit_depth),
            (ChromaSubsampling::Yuv444, 8)
        );
        assert_eq!(frame.color_space.matrix, MatrixCoefficients::Identity);
        assert_eq!(frame.color_space.full_range, Some(true));
        let pixels = (frame.width * frame.height) as usize;
        assert_eq!(frame.bytes.len(), pixels * 3);
        for (x, y, rgb) in [
            (20, 20, [255, 255, 0]),
            (245, 20, [255, 0, 0]),
            (20, 175, [0, 0, 255]),
            (245, 175, [0, 255, 0]),
        ] {
            let index = y * frame.width as usize + x;
            assert_eq!(
                [
                    frame.bytes[2 * pixels + index],
                    frame.bytes[index],
                    frame.bytes[pixels + index]
                ],
                rgb
            );
        }
    }

    #[test]
    fn vp9_refuses_native_frame_allocations_over_the_configured_limit() {
        let mut container = MatroskaFile::open(Cursor::new(include_bytes!(
            "../tests/fixtures/three-frames-vp9.webm"
        )))
        .unwrap();
        let mut packet = Frame::default();
        assert!(container.next_frame(&mut packet).unwrap());
        assert_eq!(
            Decoder::peek_stream_dimensions(DecoderCodec::Vp9, &packet.data),
            Some((16, 16))
        );
        let mut decoder =
            Decoder::new_with_max_frame_bytes(DecoderConfig::new(DecoderCodec::Vp9), 1).unwrap();
        assert!(decoder.decode(&packet.data).is_err());
        assert!(decoder.next_frame().unwrap().is_none());
    }
}
