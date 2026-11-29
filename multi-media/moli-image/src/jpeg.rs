use libjpeg_turbo_rs::{DecodeLimits, Decoder, FrameHeader, PixelFormat, Subsampling};

use crate::{
    MAX_DECODED_RGBA_BYTES, MAX_ENCODED_IMAGE_BYTES, RasterImageFormat, RasterImageMetadata,
    RgbaImage, RgbaImageError,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedJpeg {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum JpegEncodeError {
    #[error(transparent)]
    InvalidInput(#[from] RgbaImageError),
    #[error("JPEG dimensions {width}x{height} exceed encoder limit {max_dimension}")]
    DimensionLimit {
        width: u32,
        height: u32,
        max_dimension: u32,
    },
    #[error("JPEG output contains {actual} bytes, exceeding the {max}-byte encoded image budget")]
    EncodedBufferBudgetExceeded { actual: usize, max: usize },
    #[error("JPEG encoding failed: {0}")]
    Encoding(#[from] libjpeg_turbo_rs::JpegError),
}

#[derive(Debug, thiserror::Error)]
pub enum JpegDecodeError {
    #[error("JPEG output dimensions did not match the requested scale")]
    UnexpectedDimensions,
    #[error("JPEG decoding failed: {0}")]
    Decoding(#[from] libjpeg_turbo_rs::JpegError),
    #[error("JPEG decoder produced unsupported pixel format {format}")]
    UnsupportedPixelFormat { format: &'static str },
    #[error(transparent)]
    InvalidOutput(#[from] RgbaImageError),
    #[error(transparent)]
    Color(#[from] crate::ColorDecodeError),
}

pub fn encode_jpeg(image: &RgbaImage, quality: u8) -> Result<EncodedJpeg, JpegEncodeError> {
    image.validate()?;
    let width = u16::try_from(image.width).map_err(|_| JpegEncodeError::DimensionLimit {
        width: image.width,
        height: image.height,
        max_dimension: u32::from(u16::MAX),
    })?;
    let height = u16::try_from(image.height).map_err(|_| JpegEncodeError::DimensionLimit {
        width: image.width,
        height: image.height,
        max_dimension: u32::from(u16::MAX),
    })?;
    let sampling = if quality < 90 {
        Subsampling::S420
    } else {
        Subsampling::S444
    };
    let bytes = libjpeg_turbo_rs::compress(
        &image.rgba,
        usize::from(width),
        usize::from(height),
        PixelFormat::Rgba,
        quality,
        sampling,
    )?;
    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err(JpegEncodeError::EncodedBufferBudgetExceeded {
            actual: bytes.len(),
            max: MAX_ENCODED_IMAGE_BYTES,
        });
    }
    Ok(EncodedJpeg {
        width: image.width,
        height: image.height,
        bytes,
    })
}

pub fn decode_jpeg(bytes: &[u8]) -> Result<RgbaImage, JpegDecodeError> {
    decode_jpeg_colors(bytes, true).map(|(image, _)| image)
}

pub(crate) fn decode_jpeg_colors(
    bytes: &[u8],
    convert_profile: bool,
) -> Result<crate::color::DecodedColorPixels, JpegDecodeError> {
    use crate::color::{ColorSamples, RawColorImage};

    let mut decoder = Decoder::new_with_limits(bytes, jpeg_decode_limits())?;
    let header = decoder.header();
    let (width, height) = checked_jpeg_dimensions(header)?;
    if header.precision > 8 {
        return Err(JpegDecodeError::UnsupportedPixelFormat { format: "L16" });
    }
    let components = header.components.len();
    // The metadata probe reserves color planes from markers before the first scan.
    let profile = if convert_profile && has_icc_header(bytes) {
        decoder
            .icc_profile()
            .ok()
            .flatten()
            .and_then(|bytes| moxcms::ColorProfile::new_from_slice(&bytes).ok())
    } else {
        None
    };
    let (format, layout) = match (components, profile.is_some()) {
        (4, _) => (PixelFormat::Cmyk, moxcms::Layout::Rgba),
        (1, true) => (PixelFormat::Grayscale, moxcms::Layout::Gray),
        _ => (PixelFormat::Rgba, moxcms::Layout::Rgba),
    };
    decoder.set_output_format(format);
    let mut samples = decoder.decode_image()?.into_vec();
    let cmyk = format == PixelFormat::Cmyk;
    if cmyk {
        // Convert libjpeg's inverted CMYK output to ink levels for the CMS.
        for sample in &mut samples {
            *sample = 255 - *sample;
        }
    }
    Ok(RawColorImage {
        width,
        height,
        samples: ColorSamples::U8(samples),
        layout,
        profile,
        cmyk,
    }
    .finish(convert_profile, jpeg_orientation(bytes))?)
}

pub(super) fn decode_scaled(
    bytes: &[u8],
    original: Option<(u32, u32)>,
    divisor: u32,
) -> Result<RgbaImage, JpegDecodeError> {
    let mut decoder = Decoder::new_with_limits(bytes, jpeg_decode_limits())?;
    let header = decoder.header();
    let (width, height) = checked_jpeg_dimensions(header)?;
    // Distinct original sizes can round to the same scaled dimensions.
    let orientation = jpeg_orientation(bytes);
    if original
        .is_some_and(|size| size != crate::orientation::dimensions(width, height, orientation))
    {
        return Err(JpegDecodeError::UnexpectedDimensions);
    }
    if header.precision > 8 {
        return Err(JpegDecodeError::UnsupportedPixelFormat { format: "L16" });
    }
    if header.components.len() == 4 {
        return Err(JpegDecodeError::UnsupportedPixelFormat { format: "CMYK32" });
    }
    decoder.set_output_format(PixelFormat::Rgba);
    if divisor != 1 {
        decoder.set_scale(libjpeg_turbo_rs::ScalingFactor::try_new(1, divisor)?);
    }
    let decoded = decoder.decode_image()?;
    let (width, height) = (width.div_ceil(divisor), height.div_ceil(divisor));
    if (decoded.width, decoded.height) != (width as usize, height as usize) {
        return Err(JpegDecodeError::UnexpectedDimensions);
    }
    let mut rgba = decoded.into_vec();
    crate::orientation::apply(&mut rgba, width, height, 4, orientation)?;
    let (width, height) = crate::orientation::dimensions(width, height, orientation);
    RgbaImage::try_new(width, height, rgba).map_err(Into::into)
}

pub(crate) fn jpeg_metadata(bytes: &[u8]) -> Result<RasterImageMetadata, JpegDecodeError> {
    let (width, height, precision, components) =
        match Decoder::new_header_only(bytes, jpeg_decode_limits()) {
            Ok(decoder) => {
                let header = decoder.header();
                (
                    u32::from(header.width),
                    u32::from(header.height),
                    header.precision,
                    header.components.len(),
                )
            }
            // A complete frame header is enough to probe dimensions while the
            // first scan header is still unavailable.
            Err(error @ libjpeg_turbo_rs::JpegError::UnexpectedEof) => {
                jpeg_frame_before_scan(bytes).ok_or(error)?
            }
            Err(error) => return Err(error.into()),
        };
    crate::rgba::checked_rgba_len(width, height)?;
    let color_precision = if precision > 8 || components == 4 || has_icc_header(bytes) {
        crate::RasterColorPrecision::Float32
    } else {
        crate::RasterColorPrecision::Unorm8
    };
    let exif = jpeg_exif(bytes);
    Ok(RasterImageMetadata::from_codec(
        RasterImageFormat::Jpeg,
        (width, height),
        color_precision,
        crate::orientation::from_exif(exif),
        exif,
    ))
}

fn jpeg_decode_limits() -> DecodeLimits {
    DecodeLimits {
        max_width: usize::from(u16::MAX),
        max_height: usize::from(u16::MAX),
        max_pixels: (MAX_DECODED_RGBA_BYTES / 4) as u64,
        ..DecodeLimits::default()
    }
}

fn checked_jpeg_dimensions(header: &FrameHeader) -> Result<(u32, u32), JpegDecodeError> {
    let dimensions = (u32::from(header.width), u32::from(header.height));
    crate::rgba::checked_rgba_len(dimensions.0, dimensions.1)?;
    Ok(dimensions)
}

fn has_icc_header(bytes: &[u8]) -> bool {
    header_app_data(bytes, 0xe2, b"ICC_PROFILE\0").is_some()
}

fn jpeg_orientation(bytes: &[u8]) -> image::metadata::Orientation {
    crate::orientation::from_exif(jpeg_exif(bytes))
}

fn jpeg_exif(bytes: &[u8]) -> Option<&[u8]> {
    header_app_data(bytes, 0xe1, b"Exif\0\0")
}

// Read APP metadata through the first scan, including segments after SOF.
// The probe and decoder must agree; late scan metadata cannot change dimensions
// after a resource owner has admitted and published them.
fn header_app_data<'a>(bytes: &'a [u8], app_kind: u8, signature: &[u8]) -> Option<&'a [u8]> {
    jpeg_header_segments(bytes).find_map(|(kind, segment)| {
        if kind == app_kind {
            segment.strip_prefix(signature)
        } else {
            None
        }
    })
}

fn jpeg_frame_before_scan(bytes: &[u8]) -> Option<(u32, u32, u8, usize)> {
    let (_, segment) =
        jpeg_header_segments(bytes).find(|(kind, _)| matches!(*kind, 0xc0..=0xc3 | 0xc9..=0xcb))?;
    let [
        precision,
        height_high,
        height_low,
        width_high,
        width_low,
        count,
        components @ ..,
    ] = segment
    else {
        return None;
    };
    let count = usize::from(*count);
    if !(1..=4).contains(&count) || components.len() != count * 3 {
        return None;
    }
    let width = u32::from(u16::from_be_bytes([*width_high, *width_low]));
    let height = u32::from(u16::from_be_bytes([*height_high, *height_low]));
    Some((width, height, *precision, count))
}

fn jpeg_header_segments(bytes: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut remaining = bytes.strip_prefix(&[0xff, 0xd8]).unwrap_or_default();
    std::iter::from_fn(move || {
        loop {
            let marker = remaining.strip_prefix(&[0xff])?;
            let (&kind, tail) = marker.split_first()?;
            if kind == 0xff {
                remaining = marker;
                continue;
            }
            if kind == 0xda || kind == 0xd9 {
                return None;
            }
            if kind == 0x01 || (0xd0..=0xd8).contains(&kind) {
                remaining = tail;
                continue;
            }
            let length = tail
                .get(..2)
                .map(|value| usize::from(u16::from_be_bytes([value[0], value[1]])))?;
            let segment = tail.get(2..length)?;
            remaining = tail.get(length..)?;
            return Some((kind, segment));
        }
    })
    .fuse()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RgbaImage {
        RgbaImage::try_new(
            3,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255,
                255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[test]
    fn jpeg_encodes_and_decodes_with_expected_dimensions() {
        let encoded = encode_jpeg(&sample(), 80).unwrap();
        assert_eq!(&encoded.bytes[..2], &[0xff, 0xd8]);
        assert_eq!(&encoded.bytes[encoded.bytes.len() - 2..], &[0xff, 0xd9]);
        let decoded = decode_jpeg(&encoded.bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (3, 2));
        assert_eq!(decoded.rgba.len(), 3 * 2 * 4);
    }

    #[test]
    fn jpeg_preserves_chroma_sampling_and_discards_alpha() {
        let opaque = sample();
        let mut transparent = opaque.clone();
        for pixel in transparent.rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 0;
        }
        for (quality, sampling) in [(89, Subsampling::S420), (90, Subsampling::S444)] {
            let encoded = encode_jpeg(&opaque, quality).unwrap();
            assert_eq!(
                libjpeg_turbo_rs::probe(&encoded.bytes).unwrap().subsampling,
                sampling
            );
            assert_eq!(encode_jpeg(&transparent, quality).unwrap(), encoded);
        }
    }

    #[test]
    fn probe_progressive_jpeg_needs_no_scan_data() {
        let bytes = libjpeg_turbo_rs::compress_progressive(
            &[128; 8 * 8],
            8,
            8,
            PixelFormat::Grayscale,
            75,
            Subsampling::S444,
        )
        .unwrap();
        let scan = bytes
            .windows(2)
            .position(|marker| marker == [0xff, 0xda])
            .unwrap();
        let scan_len = u16::from_be_bytes([bytes[scan + 2], bytes[scan + 3]]);
        let headers = &bytes[..scan + 2 + usize::from(scan_len)];
        assert_eq!(
            jpeg_metadata(headers).unwrap(),
            RasterImageMetadata {
                format: RasterImageFormat::Jpeg,
                width: 8,
                height: 8,
                color_precision: crate::RasterColorPrecision::Unorm8,
                preferred_density_corrected_dimensions: None,
            }
        );
        let image = decode_jpeg(&bytes).unwrap();
        assert_eq!(image.rgba, [128, 128, 128, 255].repeat(8 * 8));
    }

    #[test]
    fn decode_lossless_grayscale_preserves_samples() {
        let samples = [5, 32, 97, 129, 202, 255];
        let bytes =
            libjpeg_turbo_rs::compress_lossless(&samples, 3, 2, PixelFormat::Grayscale).unwrap();
        let image = decode_jpeg(&bytes).unwrap();
        assert_eq!((image.width, image.height), (3, 2));
        for (pixel, value) in image.rgba.as_chunks::<4>().0.iter().zip(samples) {
            assert_eq!(*pixel, [value, value, value, 255]);
        }
    }

    #[test]
    fn jpeg_dimensions_reject_an_rgba_buffer_above_the_budget() {
        let mut bytes = encode_jpeg(&sample(), 75).unwrap().bytes;
        let frame = bytes
            .windows(2)
            .position(|marker| marker == [0xff, 0xc0])
            .unwrap();
        let dimension = 8192_u16.to_be_bytes();
        bytes[frame + 5..frame + 7].copy_from_slice(&dimension);
        bytes[frame + 7..frame + 9].copy_from_slice(&dimension);
        for result in [
            jpeg_metadata(&bytes).map(|_| ()),
            decode_jpeg(&bytes).map(|_| ()),
        ] {
            assert!(matches!(
                result,
                Err(JpegDecodeError::InvalidOutput(
                    RgbaImageError::BufferBudgetExceeded { .. }
                ))
            ));
        }
    }

    #[test]
    fn encode_rejects_inconsistent_rgba_metadata() {
        let image = RgbaImage {
            width: 2,
            height: 2,
            rgba: vec![0; 15],
        };
        assert!(matches!(
            encode_jpeg(&image, 80),
            Err(JpegEncodeError::InvalidInput(
                RgbaImageError::InvalidBufferLength { .. }
            ))
        ));
    }
}
