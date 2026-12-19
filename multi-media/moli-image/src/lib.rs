//! Bounded raster buffers, image codecs, and SVG image metadata.
//!
//! This crate deliberately does not know about DOM, layout, paint snapshots,
//! or protocol commands. It owns metadata-only probes and bounded decode
//! contracts; renderer resource owners decide when and how long results live.

mod bounded;
mod budget;
mod color;
#[cfg(test)]
mod color_tests;
mod exif;
mod ico;
mod jpeg;
mod orientation;
#[cfg(test)]
mod orientation_tests;
mod png;
mod raster;
mod rgba;
mod scale;
mod svg;
mod webp;

pub use budget::{MAX_DECODED_RGBA_BYTES, MAX_ENCODED_IMAGE_BYTES};
pub use color::{
    ColorDecodeError, ColorManagedRasterImage, RasterColorPrecision, UnconvertedRasterPixels,
};
pub use ico::IcoDecodeError;
pub use jpeg::{EncodedJpeg, JpegDecodeError, JpegEncodeError, decode_jpeg, encode_jpeg};
pub use png::{
    EncodedPng, PngColorSpace, PngDecodeError, PngEncodeError, PngEncodeOptions, PngRgba,
    decode_png, encode_png, encode_png_rgba, encode_png_rgba8, encode_png_rgba8_with_options,
    encode_png_with_options,
};
pub use raster::{
    ColorProfileConversion, DecodedRasterImage, RasterDecodeError, RasterImageFormat,
    RasterImageMetadata, decode_raster_image, decode_raster_image_with_color_conversion,
    decode_raster_image_with_metadata, probe_raster_image, raster_image_dimensions,
    supports_image_mime_essence,
};
pub use rgba::{
    GAUSSIAN_BLUR_OUTSET, PixelLease, PixelStorage, RgbaImage, RgbaImageError,
    validate_gaussian_blur,
};
pub use scale::{RasterDecodePlan, RasterRegion};
pub use svg::{
    MAX_ENCODED_SVG_BYTES, SvgDecodeError, SvgImageMetadata, probe_svg_image,
    svg_image_metadata_from_root_attributes,
};
