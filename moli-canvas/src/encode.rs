use moli_web_mime::{
    MimeSniffingContext, data_url_body_and_computed_mime_type, is_image_mime_essence,
    is_svg_image_mime_essence,
};

use crate::types::byte_len;

pub fn encode_canvas_rgba8(
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    mime_type: &str,
    quality: Option<f64>,
) -> Option<(Vec<u8>, &'static str)> {
    if width == 0 || height == 0 {
        return None;
    }
    if mime_type.eq_ignore_ascii_case("image/jpeg") {
        encode_jpeg_rgba8(bytes, width, height, quality).map(|bytes| (bytes, "image/jpeg"))
    } else {
        encode_png_rgba8(&bytes, width, height).map(|bytes| (bytes, "image/png"))
    }
}

pub fn encode_canvas_data_url(
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    mime_type: &str,
    quality: Option<f64>,
) -> Option<String> {
    if width == 0 || height == 0 {
        return Some("data:,".to_owned());
    }
    let (bytes, mime_type) = encode_canvas_rgba8(bytes, width, height, mime_type, quality)?;
    Some(data_url(mime_type, bytes))
}

pub fn encode_data_url(bytes: &[u8], width: u32, height: u32) -> Option<String> {
    if width == 0 || height == 0 {
        return Some("data:,".to_owned());
    }
    encode_png_rgba8(bytes, width, height).map(|bytes| data_url("image/png", bytes))
}

fn encode_png_rgba8(bytes: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if byte_len(width, height)? != bytes.len() {
        return None;
    }
    moli_image::encode_png_rgba8(width, height, bytes)
        .ok()
        .map(|png| png.bytes)
}

pub fn encode_jpeg_data_url(
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    quality: Option<f64>,
) -> Option<String> {
    encode_canvas_data_url(bytes, width, height, "image/jpeg", quality)
}

pub fn encode_jpeg_rgba8(
    mut bytes: Vec<u8>,
    width: u32,
    height: u32,
    quality: Option<f64>,
) -> Option<Vec<u8>> {
    let quality = quality
        .filter(|quality| (0.0..=1.0).contains(quality))
        .map(|quality| (quality * 100.0).round() as u8)
        .unwrap_or(92);
    // JPEG has no alpha channel. Composite onto opaque black before encoding.
    crate::premultiply_rgba8_in_place(&mut bytes)?;
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    let image = moli_image::RgbaImage::try_new(width, height, bytes).ok()?;
    moli_image::encode_jpeg(&image, quality)
        .ok()
        .map(|jpeg| jpeg.bytes)
}

fn data_url(mime_type: &str, encoded: Vec<u8>) -> String {
    let mut data_url = format!("data:{mime_type};base64,");
    base64::Engine::encode_string(
        &base64::engine::general_purpose::STANDARD,
        encoded,
        &mut data_url,
    );
    data_url
}

pub fn data_image_intrinsic_dimensions(src: &str) -> Option<(u32, u32)> {
    let (bytes, computed_mime_type) =
        data_url_body_and_computed_mime_type(src, MimeSniffingContext::Image)?;
    image_intrinsic_dimensions_from_bytes(&bytes, &computed_mime_type)
}

pub fn image_intrinsic_dimensions_from_bytes(
    bytes: &[u8],
    computed_mime_type: &str,
) -> Option<(u32, u32)> {
    if !is_image_mime_essence(computed_mime_type) {
        return None;
    }
    if is_svg_image_mime_essence(computed_mime_type) {
        return moli_image::probe_svg_image(bytes)
            .ok()?
            .concrete_dimensions();
    }
    image_dimensions_from_bytes(bytes)
}

pub fn data_image_rgba8_pixels(src: &str) -> Option<(Vec<u8>, u32, u32)> {
    let (bytes, computed_mime_type) =
        data_url_body_and_computed_mime_type(src, MimeSniffingContext::Image)?;
    if !is_image_mime_essence(&computed_mime_type) || is_svg_image_mime_essence(&computed_mime_type)
    {
        return None;
    }
    let decoded = moli_image::decode_raster_image(&bytes).ok()?.image;
    Some((decoded.rgba, decoded.width, decoded.height))
}

pub fn image_dimensions_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    moli_image::raster_image_dimensions(bytes).ok()
}
