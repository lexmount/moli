use anyhow::{Result, anyhow, ensure};
use moli_image::RgbaImage;
use rsmpeg::avcodec::{AVCodec, AVCodecContext, AVCodecParameters, AVPacket};
use rsmpeg::avutil::AVFrame;
use rsmpeg::error::RsmpegError;
use rsmpeg::ffi;
use rsmpeg::swscale::SwsContext;
use std::sync::Arc;

pub(super) const MICROSECONDS: ffi::AVRational = ffi::AVRational {
    num: 1,
    den: 1_000_000,
};
const MAX_FRAME_PIXELS: i64 = 4096 * 2304;

pub struct VideoFrame {
    pub timestamp: f64,
    pub duration: f64,
    pub image: Arc<RgbaImage>,
}

pub(super) struct H264Decoder {
    codec: AVCodecContext,
    scaler: SwsContext,
}

pub(super) enum Decoded {
    Frame(AVFrame),
    NeedsPacket,
    EndOfStream,
}

impl H264Decoder {
    pub(super) fn new(parameters: &AVCodecParameters, low_latency: bool) -> Result<Self> {
        let decoder = AVCodec::find_decoder(ffi::AV_CODEC_ID_H264)
            .ok_or_else(|| anyhow!("FFmpeg H.264 decoder is unavailable"))?;
        let mut codec = AVCodecContext::new(&decoder);
        codec.apply_codecpar(parameters)?;
        codec.set_pkt_timebase(MICROSECONDS);
        codec.set_max_pixels(MAX_FRAME_PIXELS);
        let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
        codec.set_thread_count(cores.clamp(1, 4) as i32);
        let mut thread_type = ffi::FF_THREAD_SLICE;
        if !low_latency {
            thread_type |= ffi::FF_THREAD_FRAME;
        }
        codec.set_thread_type(thread_type as i32);
        codec.open(None)?;
        let scaler = SwsContext::for_frames().ok_or_else(|| anyhow!("allocate video scaler"))?;
        Ok(Self { codec, scaler })
    }

    pub(super) fn receive(&mut self) -> Result<Decoded> {
        match self.codec.receive_frame() {
            Ok(frame) => Ok(Decoded::Frame(frame)),
            Err(RsmpegError::DecoderDrainError) => Ok(Decoded::NeedsPacket),
            Err(RsmpegError::DecoderFlushedError) => Ok(Decoded::EndOfStream),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn send(&mut self, packet: Option<&AVPacket>) -> Result<()> {
        // The caller sends only after receive reports EAGAIN. FFmpeg guarantees
        // that both ends cannot return EAGAIN at the same time.
        self.codec.send_packet(packet)?;
        Ok(())
    }

    pub(super) fn reset(&mut self) {
        self.codec.flush_buffers();
    }

    pub(super) fn frame(
        &mut self,
        frame: AVFrame,
        origin: i64,
        next_timestamp: &mut f64,
    ) -> Result<VideoFrame> {
        let timestamp = if frame.best_effort_timestamp == ffi::AV_NOPTS_VALUE {
            *next_timestamp
        } else {
            super::mp4::as_seconds(frame.best_effort_timestamp.saturating_sub(origin))
        };
        let duration = super::mp4::as_seconds(frame.duration.max(0));
        *next_timestamp = timestamp + duration;
        Ok(VideoFrame {
            timestamp,
            duration,
            image: convert_pixels(&mut self.scaler, &frame)?,
        })
    }
}

fn convert_pixels(scaler: &mut SwsContext, frame: &AVFrame) -> Result<Arc<RgbaImage>> {
    let (width, height) = (frame.width, frame.height);
    ensure!(
        width > 0 && height > 0 && i64::from(width) * i64::from(height) <= MAX_FRAME_PIXELS,
        "unsupported video dimensions {width}x{height}"
    );
    ensure!(!frame.data[0].is_null(), "missing decoded video pixels");

    // Let swscale write into the allocation that will back the published frame.
    // Match FFmpeg's largest SIMD alignment and leave padding past the plane.
    const ALIGNMENT: usize = 64;
    let row_bytes = width as usize * 4;
    let rows = height as usize;
    let stride = row_bytes.next_multiple_of(ALIGNMENT);
    let mut pixels =
        vec![0; stride * rows + ALIGNMENT - 1 + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize];
    let offset = pixels.as_ptr().align_offset(ALIGNMENT);

    let mut rgba = AVFrame::new();
    rgba.set_width(width);
    rgba.set_height(height);
    rgba.set_format(ffi::AV_PIX_FMT_RGBA);
    rgba.set_colorspace(ffi::AVCOL_SPC_RGB);
    rgba.set_color_range(ffi::AVCOL_RANGE_JPEG);
    rgba.set_color_primaries(frame.color_primaries);
    rgba.set_color_trc(frame.color_trc);
    // The destination frame borrows initialized storage for this synchronous
    // conversion. With no AVBufferRef attached, dropping it leaves pixels owned by Rust.
    rgba.data_mut()[0] = pixels[offset..].as_mut_ptr();
    rgba.linesize_mut()[0] = i32::try_from(stride)?;
    scaler.convert_frame(frame, &mut rgba)?;
    drop(rgba);

    let packed_len = row_bytes * rows;
    if stride != row_bytes {
        for row in 0..rows {
            let start = offset + row * stride;
            pixels.copy_within(start..start + row_bytes, row * row_bytes);
        }
    } else if offset != 0 {
        pixels.copy_within(offset..offset + packed_len, 0);
    }
    pixels.truncate(packed_len);
    Ok(Arc::new(RgbaImage::try_new(
        width as u32,
        height as u32,
        pixels,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_aligned_and_padded_rows_to_packed_rgba() -> Result<()> {
        let mut scaler = SwsContext::for_frames().expect("video scaler");
        for width in [16, 17] {
            let mut source = AVFrame::new();
            source.set_width(width);
            source.set_height(3);
            source.set_format(ffi::AV_PIX_FMT_RGB24);
            source.set_colorspace(ffi::AVCOL_SPC_RGB);
            source.set_color_range(ffi::AVCOL_RANGE_JPEG);
            source.alloc_buffer()?;

            let mut expected = Vec::new();
            for y in 0..3_usize {
                for x in 0..width as usize {
                    let [r, g, b] = [x as u8 * 4, y as u8 * 60, 170];
                    let offset = y * source.linesize[0] as usize + x * 3;
                    // The RGB24 plane has writable storage for all three channels.
                    unsafe {
                        source.data[0]
                            .add(offset)
                            .cast::<[u8; 3]>()
                            .write([r, g, b]);
                    }
                    expected.extend_from_slice(&[r, g, b, 255]);
                }
            }

            let image = convert_pixels(&mut scaler, &source)?;
            assert_eq!((image.width, image.height), (width as u32, 3));
            assert_eq!(image.rgba, expected);
        }
        Ok(())
    }
}
