use std::io::Cursor;

use image::{
    DynamicImage, ImageDecoder, ImageFormat, Limits,
    codecs::{bmp::BmpDecoder, gif::GifDecoder},
};

use crate::{
    JpegDecodeError, MAX_DECODED_RGBA_BYTES, MAX_ENCODED_IMAGE_BYTES, PngDecodeError, RgbaImage,
    RgbaImageError, decode_jpeg, decode_png, jpeg::jpeg_metadata, png::png_metadata,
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
    Avif,
    Bmp,
    Ico,
}

impl RasterImageFormat {
    fn from_image_format(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::Gif => Some(Self::Gif),
            ImageFormat::Avif => Some(Self::Avif),
            ImageFormat::WebP => Some(Self::WebP),
            ImageFormat::Ico => Some(Self::Ico),
            ImageFormat::Bmp => Some(Self::Bmp),
            _ => None,
        }
    }
}

pub fn supports_image_mime_essence(essence: &str) -> bool {
    if essence == "image/svg+xml" {
        return true;
    }
    let essence = match essence {
        "image/x-png" | "image/apng" => "image/png",
        "image/pjpeg" => "image/jpeg",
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
    /// Presentation size from EXIF before applying the selected source density.
    pub preferred_density_corrected_dimensions: Option<(u32, u32)>,
}

impl RasterImageMetadata {
    pub(crate) fn from_codec(
        format: RasterImageFormat,
        (width, height): (u32, u32),
        exif: Option<&[u8]>,
    ) -> Self {
        let preferred_density_corrected_dimensions = exif.and_then(|exif| {
            crate::exif::preferred_density_corrected_dimensions(exif, width, height)
        });
        Self {
            format,
            width,
            height,
            preferred_density_corrected_dimensions,
        }
    }

    pub fn presentation_dimensions(self) -> (u32, u32) {
        self.preferred_density_corrected_dimensions
            .unwrap_or((self.width, self.height))
    }

    /// Returns the validated RGBA8 allocation required by this image.
    pub fn decoded_byte_len(self) -> usize {
        crate::rgba::checked_rgba_len(self.width, self.height)
            .expect("raster metadata is validated before construction")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedRasterImage {
    pub metadata: RasterImageMetadata,
    pub image: RgbaImage,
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
    #[error(transparent)]
    Ico(#[from] crate::IcoDecodeError),
    #[error("PNG image could not be decoded: {0}")]
    Png(#[from] PngDecodeError),
    #[error("JPEG image could not be decoded: {0}")]
    Jpeg(#[from] JpegDecodeError),
    #[error("AVIF image could not be decoded: {0}")]
    Avif(#[from] heifer::Error),
    #[error("WebP image could not be decoded: {0}")]
    WebP(&'static str),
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
}

pub fn probe_raster_image(bytes: &[u8]) -> Result<RasterImageMetadata, RasterDecodeError> {
    check_encoded_budget(bytes)?;
    let format = image::guess_format(bytes).map_err(|_| RasterDecodeError::UnknownFormat)?;
    let admitted = RasterImageFormat::from_image_format(format)
        .ok_or(RasterDecodeError::UnsupportedFormat(format))?;
    let metadata = match admitted {
        RasterImageFormat::Png => png_metadata(bytes)?,
        RasterImageFormat::Jpeg => jpeg_metadata(bytes)?,
        RasterImageFormat::Avif => {
            // Container transforms also apply to the decoded primary image.
            let info = heifer::read_info(bytes)?;
            RasterImageMetadata::from_codec(admitted, (info.width, info.height), None)
        }
        RasterImageFormat::WebP => crate::webp::metadata(bytes)?,
        RasterImageFormat::Ico if let Some(icon) = crate::ico::png_icon(bytes)? => {
            icon.metadata()?
        }
        RasterImageFormat::Gif | RasterImageFormat::Bmp | RasterImageFormat::Ico => {
            let decoder = image_decoder(bytes, admitted).map_err(RasterDecodeError::Metadata)?;
            RasterImageMetadata::from_codec(admitted, decoder.dimensions(), None)
        }
    };
    crate::rgba::checked_rgba_len(metadata.width, metadata.height)?;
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

/// Decodes pixels after a caller has already probed the same immutable byte
/// buffer. This lets resource owners reserve aggregate decoded-byte budget
/// before allocating RGBA without parsing metadata a second time.
pub fn decode_raster_image_with_metadata(
    bytes: &[u8],
    metadata: RasterImageMetadata,
) -> Result<DecodedRasterImage, RasterDecodeError> {
    check_encoded_budget(bytes)?;
    let image = match metadata.format {
        RasterImageFormat::Png => decode_png(bytes)?,
        RasterImageFormat::Jpeg => decode_jpeg(bytes)?,
        RasterImageFormat::Avif => {
            // Image jobs are already scheduled by the resource owner. Limit
            // each job independently, including coded tiles before cropping.
            let options = heifer::Options::new()
                .with_max_threads(1)
                .with_max_pixels((MAX_DECODED_RGBA_BYTES / 4) as u64);
            let image = heifer::decode_srgb_rgba8(bytes, &options)?;
            RgbaImage::try_new(image.width, image.height, image.data)?
        }
        RasterImageFormat::WebP => {
            crate::webp::decode(bytes, metadata, (metadata.width, metadata.height))?
                .expect("full WebP canvas needs no fallback")
        }
        RasterImageFormat::Ico if let Some(icon) = crate::ico::png_icon(bytes)? => icon.decode()?,
        format @ (RasterImageFormat::Gif | RasterImageFormat::Bmp | RasterImageFormat::Ico) => {
            let decoded = decode_with_image(bytes, format)
                .map_err(|source| RasterDecodeError::Image { format, source })?;
            let rgba = decoded.into_rgba8();
            RgbaImage::try_new(rgba.width(), rgba.height(), rgba.into_raw())?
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
    Ok(DecodedRasterImage { metadata, image })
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

fn decode_with_image(bytes: &[u8], format: RasterImageFormat) -> image::ImageResult<DynamicImage> {
    let mut decoder = image_decoder(bytes, format)?;
    // Match ImageReader's combined destination and decoder allocation limit.
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED_RGBA_BYTES as u64);
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    DynamicImage::from_decoder(decoder)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Encoded with ravif 0.13 from three red pixels with decreasing alpha.
    const AVIF: &[u8] = include_bytes!("../tests/fixtures/red-alpha.avif");

    #[test]
    fn avif_uses_the_bounded_raster_pipeline_and_preserves_straight_alpha() {
        assert!(supports_image_mime_essence("image/avif"));
        let metadata = probe_raster_image(AVIF).unwrap();
        assert_eq!(metadata.format, RasterImageFormat::Avif);
        assert_eq!(metadata.presentation_dimensions(), (3, 1));
        assert_eq!(metadata.decoded_byte_len(), 12);
        let decoded = decode_raster_image_with_metadata(AVIF, metadata).unwrap();
        let pixels = &decoded.image.rgba;
        for (pixel, alpha) in pixels.as_chunks::<4>().0.iter().zip([255, 128, 0]) {
            assert_eq!(pixel[3], alpha);
            if alpha != 0 {
                assert!(pixel[0] > 200 && pixel[1] < 30 && pixel[2] < 60);
            }
        }
        let wrong = RasterImageMetadata {
            width: 4,
            ..metadata
        };
        assert!(matches!(
            decode_raster_image_with_metadata(AVIF, wrong),
            Err(RasterDecodeError::MetadataMismatch { .. })
        ));
    }

    #[test]
    fn avif_rejects_truncation_and_oversized_presentation_before_decode() {
        assert!(decode_raster_image(&AVIF[..AVIF.len() - 10]).is_err());
        let mut bytes = AVIF.to_vec();
        let ispe = bytes.windows(4).position(|bytes| bytes == b"ispe").unwrap();
        bytes[ispe + 8..ispe + 12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(probe_raster_image(&bytes).is_err());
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

    #[test]
    fn probes_and_decodes_png_through_the_common_resource_contract() {
        let encoded = encode_png_with_options(&sample(), PngEncodeOptions::default()).unwrap();
        assert_eq!(
            probe_raster_image(&encoded.bytes).unwrap(),
            RasterImageMetadata {
                format: RasterImageFormat::Png,
                width: 2,
                height: 2,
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
        // TIFF is recognized by the format probe but has no browser decoder.
        assert!(matches!(
            probe_raster_image(b"II*\0\x08\0\0\0"),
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
                preferred_density_corrected_dimensions: None,
            }
        );
        assert_eq!(metadata.decoded_byte_len(), 16);
        let decoded = decode_raster_image_with_metadata(&bytes, metadata).unwrap();
        assert_eq!(
            decoded.image,
            RgbaImage::try_new(2, 2, bmp_rgb_pixels()).unwrap()
        );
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
                preferred_density_corrected_dimensions: None,
            }
        );
        assert_eq!(decode_raster_image(&webp).unwrap().image, sample());
    }
}
