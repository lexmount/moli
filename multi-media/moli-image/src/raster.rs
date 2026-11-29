use std::io::Cursor;

use image::metadata::Orientation;
use image::{
    DynamicImage, ImageDecoder, ImageFormat, Limits,
    codecs::{bmp::BmpDecoder, gif::GifDecoder},
};

use crate::{
    ColorManagedRasterImage, JpegDecodeError, MAX_DECODED_RGBA_BYTES, MAX_ENCODED_IMAGE_BYTES,
    PngDecodeError, RasterColorPrecision, RgbaImage, RgbaImageError,
    jpeg::{decode_jpeg_colors, jpeg_metadata},
    png::{decode_png_colors, png_metadata},
};

/// Static raster formats admitted by the HTML image pipeline.
///
/// GIF and WebP are decoded to their first composited frame. Moli has no
/// animation timeline/compositor, so later frames deliberately remain outside
/// this codec contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RasterImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Ico,
}

impl RasterImageFormat {
    fn from_image_format(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::Gif => Some(Self::Gif),
            ImageFormat::WebP => Some(Self::WebP),
            ImageFormat::Bmp => Some(Self::Bmp),
            ImageFormat::Ico => Some(Self::Ico),
            _ => None,
        }
    }
}

/// Whether the image pipeline can consume a parsed, lowercase MIME essence.
/// Keep preload admission tied to the codecs admitted by the image decoder.
pub fn supports_image_mime_essence(essence: &str) -> bool {
    if essence == "image/svg+xml" {
        return true;
    }
    let essence = match essence {
        "image/x-png" | "image/apng" => "image/png",
        "image/jpg" | "image/pjpeg" => "image/jpeg",
        _ => essence,
    };
    ImageFormat::from_mime_type(essence)
        .and_then(RasterImageFormat::from_image_format)
        .is_some()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct RasterImageMetadata {
    pub format: RasterImageFormat,
    pub width: u32,
    pub height: u32,
    pub color_precision: RasterColorPrecision,
    /// Presentation size from EXIF before applying the selected source density.
    pub preferred_density_corrected_dimensions: Option<(u32, u32)>,
}

impl RasterImageMetadata {
    pub(crate) fn from_codec(
        format: RasterImageFormat,
        (width, height): (u32, u32),
        color_precision: RasterColorPrecision,
        orientation: Orientation,
        exif: Option<&[u8]>,
    ) -> Self {
        let preferred_density_corrected_dimensions = exif
            .and_then(|exif| {
                crate::exif::preferred_density_corrected_dimensions(exif, width, height)
            })
            .map(|(width, height)| crate::orientation::dimensions(width, height, orientation));
        let (width, height) = crate::orientation::dimensions(width, height, orientation);
        Self {
            format,
            width,
            height,
            color_precision,
            preferred_density_corrected_dimensions,
        }
    }

    pub fn presentation_dimensions(self) -> (u32, u32) {
        self.preferred_density_corrected_dimensions
            .unwrap_or((self.width, self.height))
    }

    /// Retained layout pixels plus any high precision Canvas colors.
    pub fn decoded_byte_len(self) -> usize {
        let rgba = crate::rgba::checked_rgba_len(self.width, self.height)
            .expect("raster metadata is validated before construction");
        rgba / 4 * self.color_precision.retained_bytes_per_pixel()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedRasterImage {
    pub metadata: RasterImageMetadata,
    pub image: RgbaImage,
    pub color_managed: Option<ColorManagedRasterImage>,
}

#[derive(Clone, Copy, Default)]
pub enum ColorProfileConversion {
    #[default]
    Apply,
    Ignore,
}

#[derive(Debug, thiserror::Error)]
pub enum RasterDecodeError {
    #[error("encoded image contains {actual} bytes, exceeding the {max}-byte input budget")]
    EncodedBufferBudgetExceeded { actual: usize, max: usize },
    #[error("image format could not be identified")]
    UnknownFormat,
    #[error("image format {0:?} is not supported")]
    UnsupportedFormat(ImageFormat),
    #[error("image metadata could not be decoded: {0}")]
    Metadata(#[source] image::ImageError),
    #[error("PNG image could not be decoded: {0}")]
    Png(#[from] PngDecodeError),
    #[error("JPEG image could not be decoded: {0}")]
    Jpeg(#[from] JpegDecodeError),
    #[error("WebP image could not be decoded: {0}")]
    WebP(&'static str),
    #[error("ICO image could not be decoded: {0}")]
    Ico(#[from] crate::IcoDecodeError),
    #[error("{format:?} image could not be decoded: {source}")]
    Image {
        format: RasterImageFormat,
        #[source]
        source: image::ImageError,
    },
    #[error(
        "decoded image dimensions {actual_width}x{actual_height} do not match probed metadata {expected_width}x{expected_height}"
    )]
    MetadataMismatch {
        expected_width: u32,
        expected_height: u32,
        actual_width: u32,
        actual_height: u32,
    },
    #[error(transparent)]
    InvalidOutput(#[from] RgbaImageError),
    #[error(transparent)]
    Color(#[from] crate::ColorDecodeError),
}

pub fn probe_raster_image(bytes: &[u8]) -> Result<RasterImageMetadata, RasterDecodeError> {
    check_encoded_budget(bytes)?;
    let format = image::guess_format(bytes).map_err(|_| RasterDecodeError::UnknownFormat)?;
    let admitted = RasterImageFormat::from_image_format(format)
        .ok_or(RasterDecodeError::UnsupportedFormat(format))?;
    let png_icon = if admitted == RasterImageFormat::Ico {
        crate::ico::png_icon(bytes)?
    } else {
        None
    };
    let metadata = match (admitted, png_icon) {
        (RasterImageFormat::Png, _) => png_metadata(bytes)?,
        (RasterImageFormat::Jpeg, _) => jpeg_metadata(bytes)?,
        (RasterImageFormat::Ico, Some(icon)) => icon.metadata()?,
        (RasterImageFormat::WebP, _) => crate::webp::metadata(bytes)?,
        (RasterImageFormat::Gif | RasterImageFormat::Bmp | RasterImageFormat::Ico, _) => {
            let mut decoder =
                image_decoder(bytes, admitted).map_err(RasterDecodeError::Metadata)?;
            let dimensions = decoder.dimensions();
            let exif = decoder
                .exif_metadata()
                .map_err(RasterDecodeError::Metadata)?;
            let orientation = decoder.orientation().map_err(RasterDecodeError::Metadata)?;
            let color_precision = if decoder
                .icc_profile()
                .map_err(RasterDecodeError::Metadata)?
                .is_some()
            {
                RasterColorPrecision::Float32
            } else {
                RasterColorPrecision::Unorm8
            };
            RasterImageMetadata::from_codec(
                admitted,
                dimensions,
                color_precision,
                orientation,
                exif.as_deref(),
            )
        }
    };
    let (width, height) = (metadata.width, metadata.height);
    crate::rgba::checked_rgba_len(width, height)?;
    if metadata.decoded_byte_len() > crate::budget::MAX_DECODED_COLOR_BYTES {
        return Err(RgbaImageError::BufferBudgetExceeded {
            width,
            height,
            required: metadata.decoded_byte_len(),
            max: crate::budget::MAX_DECODED_COLOR_BYTES,
        }
        .into());
    }
    Ok(metadata)
}

/// Reads encoded raster dimensions without allocating or decoding an RGBA surface.
///
/// The decoder only parses enough format metadata to determine width and
/// height. Call [`decode_raster_image`] only when a consumer explicitly needs
/// pixels.
pub fn raster_image_dimensions(bytes: &[u8]) -> Result<(u32, u32), RasterDecodeError> {
    let metadata = probe_raster_image(bytes)?;
    Ok((metadata.width, metadata.height))
}

pub fn decode_raster_image(bytes: &[u8]) -> Result<DecodedRasterImage, RasterDecodeError> {
    let metadata = probe_raster_image(bytes)?;
    decode_raster_image_with_metadata(bytes, metadata)
}

pub fn decode_raster_image_with_color_conversion(
    bytes: &[u8],
    conversion: ColorProfileConversion,
) -> Result<DecodedRasterImage, RasterDecodeError> {
    decode_raster(bytes, probe_raster_image(bytes)?, conversion)
}

/// Decodes pixels after a caller has already probed the same immutable byte
/// buffer. This lets resource owners reserve aggregate decoded-byte budget
/// before allocating RGBA without parsing metadata a second time.
pub fn decode_raster_image_with_metadata(
    bytes: &[u8],
    metadata: RasterImageMetadata,
) -> Result<DecodedRasterImage, RasterDecodeError> {
    decode_raster(bytes, metadata, ColorProfileConversion::Apply)
}

fn decode_raster(
    bytes: &[u8],
    metadata: RasterImageMetadata,
    conversion: ColorProfileConversion,
) -> Result<DecodedRasterImage, RasterDecodeError> {
    check_encoded_budget(bytes)?;
    let convert_profile = matches!(conversion, ColorProfileConversion::Apply);
    let png_icon = if metadata.format == RasterImageFormat::Ico {
        crate::ico::png_icon(bytes)?
    } else {
        None
    };
    let (image, color_managed) = match (metadata.format, png_icon) {
        (RasterImageFormat::Png, _) => decode_png_colors(bytes, convert_profile)?,
        (RasterImageFormat::Jpeg, _) => decode_jpeg_colors(bytes, convert_profile)?,
        (RasterImageFormat::Ico, Some(icon)) => icon.decode(convert_profile)?,
        (RasterImageFormat::WebP, _) => crate::webp::decode(
            bytes,
            metadata,
            (metadata.width, metadata.height),
            convert_profile,
        )?
        .expect("full WebP canvas needs no fallback"),
        (
            format @ (RasterImageFormat::Gif | RasterImageFormat::Bmp | RasterImageFormat::Ico),
            _,
        ) => {
            let mut decoder = limited_decoder(bytes, format)
                .map_err(|source| RasterDecodeError::Image { format, source })?;
            let profile = decoder
                .icc_profile()
                .map_err(|source| RasterDecodeError::Image { format, source })?
                .and_then(|bytes| moxcms::ColorProfile::new_from_slice(&bytes).ok());
            let orientation = decoder
                .orientation()
                .map_err(|source| RasterDecodeError::Image { format, source })?;
            let decoded = DynamicImage::from_decoder(decoder)
                .map_err(|source| RasterDecodeError::Image { format, source })?;
            let rgba = decoded.into_rgba8();
            crate::color::RawColorImage {
                width: rgba.width(),
                height: rgba.height(),
                samples: crate::color::ColorSamples::U8(rgba.into_raw()),
                layout: moxcms::Layout::Rgba,
                profile,
                cmyk: false,
            }
            .finish(convert_profile, orientation)?
        }
    };
    if (image.width, image.height) != (metadata.width, metadata.height) {
        return Err(RasterDecodeError::MetadataMismatch {
            expected_width: metadata.width,
            expected_height: metadata.height,
            actual_width: image.width,
            actual_height: image.height,
        });
    }
    Ok(DecodedRasterImage {
        metadata,
        image,
        color_managed,
    })
}

pub(super) fn check_encoded_budget(bytes: &[u8]) -> Result<(), RasterDecodeError> {
    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err(RasterDecodeError::EncodedBufferBudgetExceeded {
            actual: bytes.len(),
            max: MAX_ENCODED_IMAGE_BYTES,
        });
    }
    Ok(())
}

// A generic ImageReader would pull every decoder enabled by other workspace
// dependencies (including a second WebP implementation) into this path.
fn image_decoder(
    bytes: &[u8],
    format: RasterImageFormat,
) -> image::ImageResult<Box<dyn ImageDecoder + '_>> {
    let reader = Cursor::new(bytes);
    match format {
        RasterImageFormat::Gif => Ok(Box::new(GifDecoder::new(reader)?)),
        RasterImageFormat::Bmp => Ok(Box::new(BmpDecoder::new(reader)?)),
        RasterImageFormat::Ico => Ok(Box::new(image::codecs::ico::IcoDecoder::new(reader)?)),
        _ => unreachable!(),
    }
}

fn limited_decoder(
    bytes: &[u8],
    format: RasterImageFormat,
) -> image::ImageResult<Box<dyn ImageDecoder + '_>> {
    let mut decoder = image_decoder(bytes, format)?;
    // Match ImageReader's combined destination and decoder allocation limit.
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED_RGBA_BYTES as u64);
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    Ok(decoder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PngEncodeOptions, encode_jpeg, encode_png_with_options};

    fn sample() -> RgbaImage {
        RgbaImage::try_new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
            ],
        )
        .unwrap()
    }

    fn density_exif() -> Vec<u8> {
        let mut exif = b"II\x2a\x00\x08\x00\x00\x00".to_vec();
        exif.extend_from_slice(&4_u16.to_le_bytes());
        for (tag, field_type, value) in [
            (0x011a_u16, 5_u16, 62_u32),
            (0x011b, 5, 70),
            (0x0128, 3, 2),
            (0x8769, 4, 78),
        ] {
            exif.extend_from_slice(&tag.to_le_bytes());
            exif.extend_from_slice(&field_type.to_le_bytes());
            exif.extend_from_slice(&1_u32.to_le_bytes());
            exif.extend_from_slice(&value.to_le_bytes());
        }
        exif.extend_from_slice(&0_u32.to_le_bytes());
        for _ in 0..2 {
            exif.extend_from_slice(&144_u32.to_le_bytes());
            exif.extend_from_slice(&1_u32.to_le_bytes());
        }
        exif.extend_from_slice(&2_u16.to_le_bytes());
        for (tag, value) in [(0xa002_u16, 2_u32), (0xa003, 3)] {
            exif.extend_from_slice(&tag.to_le_bytes());
            exif.extend_from_slice(&4_u16.to_le_bytes());
            exif.extend_from_slice(&1_u32.to_le_bytes());
            exif.extend_from_slice(&value.to_le_bytes());
        }
        exif.extend_from_slice(&0_u32.to_le_bytes());

        exif
    }

    #[test]
    fn png_exif_density_changes_presentation_dimensions() {
        let mut info = ::png::Info::with_size(4, 6);
        info.color_type = ::png::ColorType::Rgba;
        info.exif_metadata = Some(density_exif().into());
        let mut bytes = Vec::new();
        let mut encoder = ::png::Encoder::with_info(&mut bytes, info)
            .unwrap()
            .write_header()
            .unwrap();
        encoder.write_image_data(&[255; 4 * 6 * 4]).unwrap();
        encoder.finish().unwrap();

        let decoded = decode_raster_image(&bytes).unwrap();
        assert_eq!(decoded.metadata.presentation_dimensions(), (2, 3));
        assert_eq!((decoded.image.width, decoded.image.height), (4, 6));
    }

    #[test]
    fn webp_exif_density_changes_presentation_dimensions() {
        let image = RgbaImage::try_new(4, 6, vec![255; 4 * 6 * 4]).unwrap();
        let encoded = crate::webp::tests::encode_lossless(&image);
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x08\0\0\0\x03\0\0\x05\0\0".to_vec();
        bytes.extend_from_slice(&encoded[12..]);
        let exif = density_exif();
        bytes.extend_from_slice(b"EXIF");
        bytes.extend_from_slice(&(exif.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&exif);
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());

        let decoded = decode_raster_image(&bytes).unwrap();
        assert_eq!(decoded.metadata.presentation_dimensions(), (2, 3));
        assert_eq!(decoded.image, image);
    }

    #[test]
    fn probes_and_decodes_png_through_the_common_resource_contract() {
        let encoded = encode_png_with_options(&sample(), PngEncodeOptions::default()).unwrap();
        assert_eq!(
            probe_raster_image(&encoded.bytes).unwrap(),
            RasterImageMetadata {
                format: RasterImageFormat::Png,
                width: 2,
                height: 2,
                color_precision: RasterColorPrecision::Unorm8,
                preferred_density_corrected_dimensions: None,
            }
        );
        assert_eq!(raster_image_dimensions(&encoded.bytes).unwrap(), (2, 2));
        assert_eq!(decode_raster_image(&encoded.bytes).unwrap().image, sample());
    }

    #[test]
    fn dimension_probe_does_not_require_or_decode_the_png_pixel_payload() {
        let encoded = encode_png_with_options(&sample(), PngEncodeOptions::default()).unwrap();
        // Keep valid structural metadata but corrupt the compressed IDAT
        // payload. A metadata probe must not inflate those pixels.
        let mut header_only = encoded.bytes.clone();
        let idat = header_only
            .windows(4)
            .position(|window| window == b"IDAT")
            .expect("encoded PNG has an IDAT chunk");
        header_only[idat + 4] ^= 0xff;

        assert_eq!(raster_image_dimensions(&header_only).unwrap(), (2, 2));
        assert!(decode_raster_image(&header_only).is_err());
    }

    #[test]
    fn rejects_non_image_and_unadmitted_raster_formats() {
        assert!(matches!(
            probe_raster_image(b"not an image"),
            Err(RasterDecodeError::UnknownFormat)
        ));
        // Recognizing a format does not enable codecs outside the admitted set.
        assert!(matches!(
            probe_raster_image(b"II\x2a\0\0\0\0\0"),
            Err(RasterDecodeError::UnsupportedFormat(ImageFormat::Tiff))
        ));
    }

    fn bmp_fixture(
        width: i32,
        height: i32,
        bits: u16,
        palette: &[[u8; 4]],
        pixels: &[u8],
    ) -> Vec<u8> {
        let offset = 54 + palette.len() * 4;
        let mut bytes = Vec::with_capacity(offset + pixels.len());
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&u32::try_from(offset + pixels.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&u32::try_from(offset).unwrap().to_le_bytes());
        bytes.extend_from_slice(&40_u32.to_le_bytes());
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&u32::try_from(pixels.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&[0; 8]);
        bytes.extend_from_slice(&u32::try_from(palette.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        assert_eq!(bytes.len(), 54);
        for entry in palette {
            bytes.extend_from_slice(entry);
        }
        bytes.extend_from_slice(pixels);
        bytes
    }

    fn bmp_rgb_pixels() -> Vec<u8> {
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ]
    }

    #[test]
    fn bmp_metadata_and_pixels_respect_bottom_up_rows_and_padding() {
        let bytes = bmp_fixture(
            2,
            2,
            24,
            &[],
            &[
                255, 0, 0, 255, 255, 255, 0xa1, 0xa2, 0, 0, 255, 0, 255, 0, 0xb1, 0xb2,
            ],
        );
        let metadata = probe_raster_image(&bytes).unwrap();
        assert_eq!(
            metadata,
            RasterImageMetadata {
                format: RasterImageFormat::Bmp,
                width: 2,
                height: 2,
                color_precision: RasterColorPrecision::Unorm8,
                preferred_density_corrected_dimensions: None,
            }
        );
        assert!(supports_image_mime_essence("image/bmp"));
        assert_eq!(metadata.decoded_byte_len(), 16);
        let decoded = decode_raster_image_with_metadata(&bytes, metadata).unwrap();
        assert_eq!(
            decoded.image,
            RgbaImage::try_new(2, 2, bmp_rgb_pixels()).unwrap()
        );
        assert!(decoded.color_managed.is_none());
    }

    #[test]
    fn bmp_negative_height_preserves_top_down_pixel_order() {
        let bytes = bmp_fixture(
            2,
            -2,
            24,
            &[],
            &[
                0, 0, 255, 0, 255, 0, 0xb1, 0xb2, 255, 0, 0, 255, 255, 255, 0xa1, 0xa2,
            ],
        );
        assert_eq!(raster_image_dimensions(&bytes).unwrap(), (2, 2));
        assert_eq!(
            decode_raster_image(&bytes).unwrap().image,
            RgbaImage::try_new(2, 2, bmp_rgb_pixels()).unwrap()
        );
    }

    #[test]
    fn bmp_indexed_pixels_use_the_palette_and_ignore_row_padding() {
        let bytes = bmp_fixture(3, 1, 8, &[[0, 0, 255, 0], [0, 255, 0, 0]], &[0, 1, 0, 0xff]);
        assert_eq!(
            decode_raster_image(&bytes).unwrap().image,
            RgbaImage::try_new(3, 1, vec![255, 0, 0, 255, 0, 255, 0, 255, 255, 0, 0, 255]).unwrap()
        );
    }

    #[test]
    fn bmp_metadata_probe_does_not_decode_a_truncated_pixel_payload() {
        let mut bytes = bmp_fixture(2, 2, 24, &[], &[0; 16]);
        bytes.truncate(54);
        assert_eq!(raster_image_dimensions(&bytes).unwrap(), (2, 2));
        assert!(matches!(
            decode_raster_image(&bytes),
            Err(RasterDecodeError::Image {
                format: RasterImageFormat::Bmp,
                ..
            })
        ));
    }

    #[test]
    fn bmp_metadata_rejects_invalid_headers_and_oversized_dimensions() {
        assert!(matches!(
            probe_raster_image(b"BM\0\0\0\0\0\0\0\0\0\0\0\0\0\0"),
            Err(RasterDecodeError::Metadata(_))
        ));
        for (width, height) in [(0, 2), (2, 0), (-2, 2), (i32::MAX, i32::MAX)] {
            assert!(
                probe_raster_image(&bmp_fixture(width, height, 24, &[], &[])).is_err(),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn common_contract_admits_jpeg_gif_and_webp_pixels() {
        let jpeg = encode_jpeg(&sample(), 90).unwrap();
        assert_eq!(
            probe_raster_image(&jpeg.bytes).unwrap(),
            RasterImageMetadata {
                format: RasterImageFormat::Jpeg,
                width: 2,
                height: 2,
                color_precision: RasterColorPrecision::Unorm8,
                preferred_density_corrected_dimensions: None,
            }
        );
        let decoded_jpeg = decode_raster_image(&jpeg.bytes).unwrap();
        assert_eq!(
            (decoded_jpeg.image.width, decoded_jpeg.image.height),
            (2, 2)
        );

        let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
        assert_eq!(
            probe_raster_image(gif).unwrap(),
            RasterImageMetadata {
                format: RasterImageFormat::Gif,
                width: 1,
                height: 1,
                color_precision: RasterColorPrecision::Unorm8,
                preferred_density_corrected_dimensions: None,
            }
        );
        let decoded_gif = decode_raster_image(gif).unwrap();
        assert_eq!((decoded_gif.image.width, decoded_gif.image.height), (1, 1));

        let webp = crate::webp::tests::encode_lossless(&sample());
        assert_eq!(
            probe_raster_image(&webp).unwrap(),
            RasterImageMetadata {
                format: RasterImageFormat::WebP,
                width: 2,
                height: 2,
                color_precision: RasterColorPrecision::Unorm8,
                preferred_density_corrected_dimensions: None,
            }
        );
        assert_eq!(decode_raster_image(&webp).unwrap().image, sample());
    }
}
