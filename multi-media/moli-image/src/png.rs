use std::io::Cursor;

use crate::{
    MAX_DECODED_RGBA_BYTES, MAX_ENCODED_IMAGE_BYTES, RgbaImage, RgbaImageError,
    bounded::BoundedBytes, rgba::checked_rgba_len,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PngEncodeOptions {
    /// Prefer lower CPU cost over smaller encoded output.
    pub optimize_for_speed: bool,
}

/// Straight-alpha samples in PNG scanline order. Sixteen-bit samples use
/// network byte order, as required by the PNG encoder.
#[derive(Clone, Copy, Debug)]
pub enum PngRgba<'a> {
    Unorm8(&'a [u8]),
    Unorm16Be(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PngColorSpace {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedPng {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum PngEncodeError {
    #[error(transparent)]
    InvalidInput(#[from] RgbaImageError),
    #[error("PNG output contains {actual} bytes, exceeding the {max}-byte encoded image budget")]
    EncodedBufferBudgetExceeded { actual: usize, max: usize },
    #[error("PNG encoding failed: {0}")]
    Encoding(#[from] png::EncodingError),
}

#[derive(Debug, thiserror::Error)]
pub enum PngDecodeError {
    #[error("PNG decoding failed: {0}")]
    Decoding(#[from] png::DecodingError),
    #[error(transparent)]
    InvalidOutput(#[from] RgbaImageError),
    #[error("PNG decoder produced unsupported color type {color_type:?}")]
    UnsupportedColorType { color_type: png::ColorType },
}

pub fn encode_png(image: &RgbaImage) -> Result<EncodedPng, PngEncodeError> {
    encode_png_rgba8_with_options(
        image.width,
        image.height,
        &image.rgba,
        PngEncodeOptions::default(),
    )
}

pub fn encode_png_with_options(
    image: &RgbaImage,
    options: PngEncodeOptions,
) -> Result<EncodedPng, PngEncodeError> {
    encode_png_rgba8_with_options(image.width, image.height, &image.rgba, options)
}

/// Encodes a borrowed RGBA8 surface without first copying it into an owned
/// [`RgbaImage`].
pub fn encode_png_rgba8(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<EncodedPng, PngEncodeError> {
    encode_png_rgba8_with_options(width, height, rgba, PngEncodeOptions::default())
}

pub fn encode_png_rgba8_with_options(
    width: u32,
    height: u32,
    rgba: &[u8],
    options: PngEncodeOptions,
) -> Result<EncodedPng, PngEncodeError> {
    encode_png_rgba(width, height, PngRgba::Unorm8(rgba), None, options)
}

/// Encode an RGBA surface without changing its color coordinates. Passing no
/// color space preserves the untagged output of the RGBA8 entry points.
pub fn encode_png_rgba(
    width: u32,
    height: u32,
    samples: PngRgba<'_>,
    color_space: Option<PngColorSpace>,
    options: PngEncodeOptions,
) -> Result<EncodedPng, PngEncodeError> {
    let count = checked_rgba_len(width, height)?;
    let (rgba, depth, expected) = match samples {
        PngRgba::Unorm8(bytes) => (bytes, png::BitDepth::Eight, count),
        PngRgba::Unorm16Be(bytes) => (
            bytes,
            png::BitDepth::Sixteen,
            count
                .checked_mul(2)
                .ok_or(RgbaImageError::BufferLengthOverflow { width, height })?,
        ),
    };
    if rgba.len() != expected {
        return Err(PngEncodeError::InvalidInput(
            RgbaImageError::InvalidBufferLength {
                expected,
                actual: rgba.len(),
            },
        ));
    }
    let mut bytes = BoundedBytes::new(MAX_ENCODED_IMAGE_BYTES);
    let result = (|| {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(depth);
        // PNG 3 cICP uses H.273 primaries and transfer characteristics,
        // followed by identity matrix coefficients and full-range RGB.
        let cicp = match color_space {
            None => None,
            Some(PngColorSpace::Srgb) => {
                encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
                None
            }
            Some(PngColorSpace::SrgbLinear) => Some([1, 8, 0, 1]),
            Some(PngColorSpace::DisplayP3) => Some([12, 13, 0, 1]),
            Some(PngColorSpace::DisplayP3Linear) => Some([12, 8, 0, 1]),
        };
        if options.optimize_for_speed {
            encoder.set_compression(png::Compression::Fast);
            encoder.set_filter(png::Filter::NoFilter);
        }
        let mut writer = encoder.write_header()?;
        // png 0.18 reads cICP but does not emit it from the header.
        if let Some(code_points) = cicp {
            writer.write_chunk(png::chunk::cICP, &code_points)?;
        }
        writer.write_image_data(rgba)?;
        writer.finish()?;
        Ok::<_, png::EncodingError>(())
    })();
    if bytes.limit_exceeded() {
        return Err(PngEncodeError::EncodedBufferBudgetExceeded {
            actual: bytes.rejected_len().unwrap_or(usize::MAX),
            max: MAX_ENCODED_IMAGE_BYTES,
        });
    }
    result?;
    let bytes = bytes.into_inner();
    Ok(EncodedPng {
        width,
        height,
        bytes,
    })
}

pub(super) fn read_png(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>, PngDecodeError> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODED_RGBA_BYTES,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let reader = decoder.read_info()?;
    let (width, height) = (reader.info().width, reader.info().height);
    checked_rgba_len(width, height)?;
    Ok(reader)
}

pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage, PngDecodeError> {
    let mut reader = read_png(bytes)?;
    let (width, height) = (reader.info().width, reader.info().height);
    let output_buffer_size = reader
        .output_buffer_size()
        .ok_or(RgbaImageError::BufferLengthOverflow { width, height })?;
    let mut decoded = vec![0; output_buffer_size];
    let output = reader.next_frame(&mut decoded)?;
    decoded.truncate(output.buffer_size());

    let rgba = match output.color_type {
        png::ColorType::Rgba => decoded,
        png::ColorType::Rgb => decoded
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        png::ColorType::Grayscale => decoded
            .into_iter()
            .flat_map(|value| [value, value, value, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => decoded
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        png::ColorType::Indexed => {
            return Err(PngDecodeError::UnsupportedColorType {
                color_type: output.color_type,
            });
        }
    };
    RgbaImage::try_new(output.width, output.height, rgba).map_err(Into::into)
}

pub(crate) fn png_metadata(bytes: &[u8]) -> Result<crate::RasterImageMetadata, PngDecodeError> {
    let decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODED_RGBA_BYTES,
        },
    );
    let reader = decoder.read_info()?;
    let info = reader.info();
    let dimensions = (info.width, info.height);
    checked_rgba_len(dimensions.0, dimensions.1)?;
    Ok(crate::RasterImageMetadata::from_codec(
        crate::RasterImageFormat::Png,
        dimensions,
        info.exif_metadata.as_deref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_png_encoder_retains_native_samples_and_color_space() {
        for (space, expected) in [
            (PngColorSpace::Srgb, None),
            (PngColorSpace::SrgbLinear, Some([1, 8, 0, 1])),
            (PngColorSpace::DisplayP3, Some([12, 13, 0, 1])),
            (PngColorSpace::DisplayP3Linear, Some([12, 8, 0, 1])),
        ] {
            let samples = [0x12, 0x34, 0x56, 0x78, 0xff, 0xff, 0x80, 0];
            let encoded = encode_png_rgba(
                1,
                1,
                PngRgba::Unorm16Be(&samples),
                Some(space),
                PngEncodeOptions::default(),
            )
            .unwrap();
            let mut reader = ::png::Decoder::new(std::io::Cursor::new(encoded.bytes))
                .read_info()
                .unwrap();
            let info = reader.info();
            assert_eq!(info.bit_depth, ::png::BitDepth::Sixteen);
            assert_eq!(info.srgb.is_some(), space == PngColorSpace::Srgb);
            assert_eq!(
                info.coding_independent_code_points.map(|c| [
                    c.color_primaries,
                    c.transfer_function,
                    c.matrix_coefficients,
                    u8::from(c.is_video_full_range_image),
                ]),
                expected
            );
            let mut actual = [0; 8];
            reader.next_frame(&mut actual).unwrap();
            assert_eq!(actual, samples);
        }
        assert!(matches!(
            encode_png_rgba(
                1,
                1,
                PngRgba::Unorm16Be(&[0; 4]),
                None,
                PngEncodeOptions::default()
            ),
            Err(PngEncodeError::InvalidInput(
                RgbaImageError::InvalidBufferLength {
                    expected: 8,
                    actual: 4
                }
            ))
        ));
    }

    fn sample() -> RgbaImage {
        RgbaImage::try_new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 128, 255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[test]
    fn default_and_fast_png_round_trip_exact_rgba() {
        for options in [
            PngEncodeOptions::default(),
            PngEncodeOptions {
                optimize_for_speed: true,
            },
        ] {
            let encoded = encode_png_with_options(&sample(), options).unwrap();
            assert_eq!(&encoded.bytes[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(decode_png(&encoded.bytes).unwrap(), sample());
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
            encode_png(&image),
            Err(PngEncodeError::InvalidInput(
                RgbaImageError::InvalidBufferLength { .. }
            ))
        ));
    }
}
