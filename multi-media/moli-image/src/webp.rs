//! Use the first WebP frame for both static and animated images. The demuxer
//! borrows the encoded buffer, so probing never allocates a pixel surface.
use std::{mem::MaybeUninit, ptr::NonNull};

use libwebp_sys::{self as webp, WebPFormatFeature::*};

use crate::{RasterDecodeError, RasterImageFormat, RasterImageMetadata, rgba::checked_rgba_len};

struct Demux<'a> {
    ptr: NonNull<webp::WebPDemuxer>,
    bytes: &'a [u8],
}

impl Drop for Demux<'_> {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner and all iterators have been released.
        unsafe { webp::WebPDemuxDelete(self.ptr.as_ptr()) };
    }
}

impl<'a> Demux<'a> {
    fn new(bytes: &'a [u8]) -> Result<Self, RasterDecodeError> {
        let data = webp::WebPData {
            bytes: bytes.as_ptr(),
            size: bytes.len(),
        };
        // SAFETY: full demux needs no state output. We keep the borrowed bytes
        // live until WebPDemuxDelete, including while inspecting chunks.
        let ptr = unsafe {
            webp::WebPDemuxInternal(
                &data,
                0,
                std::ptr::null_mut(),
                webp::WebPGetDemuxABIVersion(),
            )
        };
        let ptr = NonNull::new(ptr).ok_or(RasterDecodeError::WebP("invalid container"))?;
        Ok(Self { ptr, bytes })
    }

    fn dimensions(&self) -> (u32, u32) {
        // SAFETY: the demuxer was initialized with a complete WebP container.
        let get = |feature| unsafe { webp::WebPDemuxGetI(self.ptr.as_ptr(), feature) };
        (get(WEBP_FF_CANVAS_WIDTH), get(WEBP_FF_CANVAS_HEIGHT))
    }

    // Frame and metadata payloads are views into the original RIFF buffer.
    fn payload(&self, data: webp::WebPData) -> Option<&'a [u8]> {
        let start = data.bytes.addr().checked_sub(self.bytes.as_ptr().addr())?;
        self.bytes.get(start..)?.get(..data.size)
    }

    fn chunk(&self, name: &std::ffi::CStr) -> Option<&'a [u8]> {
        let mut chunk = MaybeUninit::uninit();
        // SAFETY: the iterator is initialized on success and released before
        // returning the slice borrowed from the input.
        unsafe {
            if webp::WebPDemuxGetChunk(self.ptr.as_ptr(), name.as_ptr(), 1, chunk.as_mut_ptr()) == 0
            {
                return None;
            }
            let mut chunk = chunk.assume_init();
            let payload = self.payload(chunk.chunk);
            webp::WebPDemuxReleaseChunkIterator(&mut chunk);
            payload
        }
    }

    fn first_frame(&self) -> Result<Frame<'a>, RasterDecodeError> {
        let mut iter = MaybeUninit::uninit();
        // SAFETY: WebPDemuxGetFrame initializes the iterator on success. Copy
        // the frame description before releasing the iterator.
        let frame = unsafe {
            if webp::WebPDemuxGetFrame(self.ptr.as_ptr(), 1, iter.as_mut_ptr()) == 0 {
                return Err(RasterDecodeError::WebP("missing first frame"));
            }
            let mut iter = iter.assume_init();
            let frame = iter;
            webp::WebPDemuxReleaseIterator(&mut iter);
            frame
        };
        Ok(Frame {
            data: self
                .payload(frame.fragment)
                .ok_or(RasterDecodeError::WebP("invalid frame"))?,
            origin: (frame.x_offset as u32, frame.y_offset as u32),
            size: (frame.width as u32, frame.height as u32),
            has_alpha: frame.has_alpha != 0,
        })
    }
}

struct Frame<'a> {
    data: &'a [u8],
    origin: (u32, u32),
    size: (u32, u32),
    has_alpha: bool,
}

pub(super) fn metadata(bytes: &[u8]) -> Result<RasterImageMetadata, RasterDecodeError> {
    let demux = Demux::new(bytes)?;
    let exif = demux.chunk(c"EXIF");
    let precision = if demux.chunk(c"ICCP").is_some() {
        crate::RasterColorPrecision::Float32
    } else {
        crate::RasterColorPrecision::Unorm8
    };
    Ok(RasterImageMetadata::from_codec(
        RasterImageFormat::WebP,
        demux.dimensions(),
        precision,
        crate::orientation::from_exif(exif),
        exif,
    ))
}

pub(super) fn decode(
    bytes: &[u8],
    source: RasterImageMetadata,
    output: (u32, u32),
    convert_profile: bool,
) -> Result<Option<crate::color::DecodedColorPixels>, RasterDecodeError> {
    crate::raster::check_encoded_budget(bytes)?;
    let demux = Demux::new(bytes)?;
    let canvas = demux.dimensions();
    let orientation = crate::orientation::from_exif(demux.chunk(c"EXIF"));
    let oriented = crate::orientation::dimensions(canvas.0, canvas.1, orientation);
    if oriented != (source.width, source.height) {
        return Err(RasterDecodeError::MetadataMismatch {
            expected_width: source.width,
            expected_height: source.height,
            actual_width: oriented.0,
            actual_height: oriented.1,
        });
    }
    checked_rgba_len(canvas.0, canvas.1)?;
    let frame = demux.first_frame()?;
    let data = frame.data;
    let (x, y) = frame.origin;
    if x >= canvas.0 || y >= canvas.1 || frame.size.0 > canvas.0 - x || frame.size.1 > canvas.1 - y
    {
        return Err(RasterDecodeError::WebP("frame outside canvas"));
    }

    // VP8L scales premultiplied pixels. Lossy VP8 scales YUV and alpha
    // separately, so filter those images after decoding like partial frames.
    let scale = output != oriented
        && frame.size == canvas
        && (!frame.has_alpha || data.starts_with(b"VP8L"));
    if output != oriented && !scale {
        return Ok(None);
    }
    let (width, height) = if scale {
        crate::orientation::dimensions(output.0, output.1, orientation)
    } else {
        canvas
    };
    let mut rgba = vec![0; checked_rgba_len(width, height)?];
    let stride = width as usize * 4;
    let offset = y as usize * stride + x as usize * 4;
    let dst = &mut rgba[offset..];

    let mut config = webp::WebPDecoderConfig::new()
        .map_err(|()| RasterDecodeError::WebP("decoder initialization failed"))?;
    config.options.use_scaling = i32::from(scale);
    config.options.scaled_width = width as i32;
    config.options.scaled_height = height as i32;
    config.output.colorspace = webp::WEBP_CSP_MODE::MODE_RGBA;
    config.output.is_external_memory = 1;
    config.output.u.RGBA = webp::WebPRGBABuffer {
        rgba: dst.as_mut_ptr(),
        stride: stride as i32,
        size: dst.len(),
    };
    // SAFETY: data and dst are disjoint and live through synchronous decoding.
    // The first frame fits the checked canvas at (x, y). Uncovered pixels
    // remain transparent. FreeDecBuffer leaves our external Vec untouched.
    let status = unsafe {
        let status = webp::WebPDecode(data.as_ptr(), data.len(), &mut config);
        webp::WebPFreeDecBuffer(&mut config.output);
        status
    };
    if status != webp::VP8StatusCode::VP8_STATUS_OK {
        return Err(RasterDecodeError::WebP("invalid frame data"));
    }
    let (image, colors) = crate::color::RawColorImage {
        width,
        height,
        samples: crate::color::ColorSamples::U8(rgba),
        layout: moxcms::Layout::Rgba,
        profile: demux
            .chunk(c"ICCP")
            .and_then(|icc| moxcms::ColorProfile::new_from_slice(icc).ok()),
        cmyk: false,
    }
    .finish(convert_profile, orientation)?;
    Ok(Some((image, colors)))
}

#[cfg(test)]
pub(crate) mod tests;
