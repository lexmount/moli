//! Power-of-two reductions and windows on the selected level. Source coordinates and intrinsic
//! dimensions stay in original pixels throughout layout.

use crate::{
    RasterDecodeError, RasterImageFormat, RasterImageMetadata, RgbaImage,
    decode_raster_image_with_metadata, jpeg,
};

/// Integer texels on a power-of-two level, including the sampler's edge
/// footprint. Each texel covers a square of `divisor` original pixels per side.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct RasterRegion {
    pub divisor: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RasterRegion {
    /// Only complete, uniform blocks use the scanline path. The limit
    /// keeps premultiplied channel sums within u32.
    pub fn level_size((width, height): (u32, u32), divisor: u32) -> Option<(u32, u32)> {
        (divisor.is_power_of_two()
            && divisor <= 256
            && width > 0
            && height > 0
            && width.is_multiple_of(divisor)
            && height.is_multiple_of(divisor))
        .then(|| (width / divisor, height / divisor))
    }

    pub fn scale(self) -> f64 {
        1. / f64::from(self.divisor)
    }
}

/// An output size and the largest RGBA allocation needed while producing it.
/// Construct this from the metadata probed on the same immutable input.
#[derive(Clone, Copy, Debug)]
pub struct RasterDecodePlan {
    source: RasterImageMetadata,
    output: (u32, u32),
    method: Method,
    region: Option<RasterRegion>,
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Full,
    Jpeg(u32),
    PngRows,
    WebP,
}

impl RasterDecodePlan {
    /// `scale` is the maximum device-pixel stretch of one original pixel.
    pub fn new(source: RasterImageMetadata, scale: f64) -> Self {
        let mut divisor = 1u32;
        if scale.is_finite() && scale > 0. {
            while divisor < source.width.max(source.height)
                && divisor <= u32::MAX / 2
                && scale * f64::from(divisor) <= 0.5
            {
                divisor *= 2;
            }
        }
        let output = (
            source.width.div_ceil(divisor),
            source.height.div_ceil(divisor),
        );
        let method = match source.format {
            _ if output == (source.width, source.height) => Method::Full,
            _ if source.color_precision != crate::RasterColorPrecision::Unorm8 => Method::Full,
            RasterImageFormat::Jpeg => Method::Jpeg(divisor.min(8)),
            RasterImageFormat::WebP => Method::WebP,
            RasterImageFormat::Png
                if RasterRegion::level_size((source.width, source.height), divisor).is_some() =>
            {
                Method::PngRows
            }
            _ => Method::Full,
        };
        Self {
            source,
            output,
            method,
            region: None,
        }
    }

    /// Only PNG currently supports a row-streamed subrectangle. Keep other
    /// codecs on the shared whole level until they support equivalent crops.
    pub fn for_region(source: RasterImageMetadata, region: RasterRegion) -> Option<Self> {
        let level = RasterRegion::level_size((source.width, source.height), region.divisor)?;
        if source.format != RasterImageFormat::Png
            || source.color_precision != crate::RasterColorPrecision::Unorm8
            || region.width == 0
            || region.height == 0
            || region.x.checked_add(region.width)? > level.0
            || region.y.checked_add(region.height)? > level.1
            || (region.width, region.height) == level
        {
            return None;
        }
        Some(Self {
            source,
            output: (region.width, region.height),
            method: Method::PngRows,
            region: Some(region),
        })
    }

    pub fn region(self) -> Option<RasterRegion> {
        self.region
    }

    /// Cached whole pixels are interchangeable with the decoder's input to
    /// area reduction. JPEG IDCT and libwebp have distinct native filters.
    pub fn can_reuse_original(self) -> bool {
        self.region.is_none_or(|r| r.divisor > 1)
            && !matches!(self.method, Method::Jpeg(_) | Method::WebP)
            && self.output != (self.source.width, self.source.height)
    }

    pub fn output_bytes(self) -> usize {
        crate::rgba::checked_rgba_len(self.output.0, self.output.1).unwrap_or(usize::MAX)
    }

    pub fn dimensions(self) -> (u32, u32) {
        self.output
    }

    fn intermediate(self) -> (u32, u32) {
        let (w, h) = (self.source.width, self.source.height);
        match self.method {
            Method::Full => (w, h),
            Method::Jpeg(d) => (w.div_ceil(d), h.div_ceil(d)),
            Method::PngRows | Method::WebP => self.output,
        }
    }

    /// Peak pixel storage for one attempt. A full-size retry needs its own
    /// reservation. PNG also retains four channel sums per output column.
    pub fn peak_rgba_bytes(self) -> usize {
        let bytes = |(w, h)| crate::rgba::checked_rgba_len(w, h).unwrap_or(usize::MAX);
        if matches!(self.method, Method::Full) {
            let working = self.source.decoded_byte_len();
            return if self.intermediate() == self.output
                || self.region.is_some_and(|r| r.divisor == 1)
            {
                working
            } else {
                working.saturating_add(self.output_bytes())
            };
        }
        if self.region.is_some_and(|r| r.divisor == 1) {
            // A full retry crops its own buffer in place.
            return bytes(self.intermediate());
        }
        let scratch = match self.method {
            Method::PngRows => (self.output.0 as usize).saturating_mul(size_of::<[u32; 4]>()),
            _ if self.intermediate() != self.output => bytes(self.intermediate()),
            _ => 0,
        };
        self.output_bytes().saturating_add(scratch)
    }

    pub fn full_decode_fallback(self) -> Option<Self> {
        (!matches!(self.method, Method::Full)).then_some(Self {
            method: Method::Full,
            ..self
        })
    }

    /// Convenience for callers without a shared pixel budget.
    pub fn decode(self, bytes: &[u8]) -> Result<RgbaImage, RasterDecodeError> {
        match self.decode_once(bytes)? {
            Some(image) => Ok(image),
            None => self
                .full_decode_fallback()
                .expect("only scaled decodes can request a retry")
                .decode(bytes),
        }
    }

    /// None means that this encoding requires the full-size plan. Never
    /// allocate a full surface on a thumbnail reservation.
    pub fn decode_once(self, bytes: &[u8]) -> Result<Option<RgbaImage>, RasterDecodeError> {
        let mut image = match self.method {
            Method::PngRows => return self.png_rows(bytes),
            Method::WebP => {
                return crate::webp::decode(bytes, self.source, self.output, true)
                    .map(|result| result.map(|(image, _)| image));
            }
            Method::Full => decode_raster_image_with_metadata(bytes, self.source)?.image,
            Method::Jpeg(divisor) => {
                crate::raster::check_encoded_budget(bytes)?;
                let Ok(image) = jpeg::decode_scaled(
                    bytes,
                    Some((self.source.width, self.source.height)),
                    divisor,
                ) else {
                    return Ok(None);
                };
                image
            }
        };
        let (width, height) = self.intermediate();
        if (image.width, image.height) != (width, height) {
            return Err(RasterDecodeError::MetadataMismatch {
                expected_width: width,
                expected_height: height,
                actual_width: image.width,
                actual_height: image.height,
            });
        }
        if self.output == (width, height) {
            return Ok(Some(image));
        }
        if let Some(region) = self.region {
            if region.divisor > 1 {
                return Ok(Some(reduce_window(&image, region)?));
            }
            // Unsupported scanline layouts use the original allocation.
            // Copy forwards: each destination ends before the next source.
            let stride = region.width as usize * 4;
            for y in 0..region.height as usize {
                let start = ((region.y as usize + y) * width as usize + region.x as usize) * 4;
                image.rgba.copy_within(start..start + stride, y * stride);
            }
            image.rgba.truncate(self.output_bytes());
            image.rgba.shrink_to_fit();
            return Ok(Some(RgbaImage::try_new(
                region.width,
                region.height,
                image.rgba,
            )?));
        }
        Ok(Some(reduce(&image, self.output.0, self.output.1)?))
    }

    /// Apply the same area filter as the decode path to a cached original.
    pub fn reduce_original(self, image: &RgbaImage) -> Option<RgbaImage> {
        if !self.can_reuse_original()
            || (image.width, image.height) != (self.source.width, self.source.height)
        {
            return None;
        }
        image.validate().ok()?;
        match self.region {
            Some(region) => reduce_window(image, region).ok(),
            None => reduce(image, self.output.0, self.output.1).ok(),
        }
    }

    // For complete, uniform blocks, consume each decoded scanline just once.
    fn png_rows(self, bytes: &[u8]) -> Result<Option<RgbaImage>, RasterDecodeError> {
        let (width, height) = self.output;
        let (sw, sh) = (self.source.width, self.source.height);
        // The plan limits each block to 256x256 so the sums fit in u32.
        let block = self.region.map_or_else(|| sw / width, |r| r.divisor);
        let (x, y) = self.region.map_or((0, 0), |r| (r.x * block, r.y * block));
        crate::raster::check_encoded_budget(bytes)?;
        let mut reader = crate::png::read_png(bytes)?;
        let info = reader.info();
        if crate::orientation::from_exif(info.exif_metadata.as_deref())
            != image::metadata::Orientation::NoTransforms
        {
            return Ok(None);
        }
        if (info.width, info.height) != (sw, sh) {
            return Err(RasterDecodeError::MetadataMismatch {
                expected_width: sw,
                expected_height: sh,
                actual_width: info.width,
                actual_height: info.height,
            });
        }
        if info.interlaced || info.animation_control.is_some() || info.frame_control.is_some() {
            return Ok(None);
        }
        let (color, _) = reader.output_color_type();
        let stride = match color {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            _ => return Ok(None),
        };
        let mut rgba = Vec::with_capacity(self.output_bytes());
        let mut sums = vec![[0u32; 4]; if block == 1 { 0 } else { width as usize }];
        let start = x as usize * stride;
        let end = start + (width * block) as usize * stride;
        let rows = y..y + height * block;
        let mut row_index = 0;
        // Consume through IDAT, including errors beyond the visible window.
        while let Some(row) = reader.next_row().map_err(crate::PngDecodeError::from)? {
            let current = row_index;
            row_index += 1;
            if !rows.contains(&current) {
                continue;
            }
            let bytes = &row.data()[start..end];
            if block == 1 {
                if stride == 4 {
                    rgba.extend_from_slice(bytes);
                } else {
                    for &[r, g, b] in bytes.as_chunks::<3>().0 {
                        rgba.extend_from_slice(&[r, g, b, 255]);
                    }
                }
                continue;
            }
            for (sum, chunk) in sums
                .iter_mut()
                .zip(bytes.chunks_exact(block as usize * stride))
            {
                let mut local = *sum;
                if stride == 3 {
                    for &[r, g, b] in chunk.as_chunks::<3>().0 {
                        local[0] += u32::from(r);
                        local[1] += u32::from(g);
                        local[2] += u32::from(b);
                    }
                } else {
                    for &[r, g, b, a] in chunk.as_chunks::<4>().0 {
                        let a = u32::from(a);
                        local[0] += u32::from(r) * a;
                        local[1] += u32::from(g) * a;
                        local[2] += u32::from(b) * a;
                        local[3] += a;
                    }
                }
                *sum = local;
            }
            if row_index.is_multiple_of(block) {
                let area = block * block;
                for sum in &mut sums {
                    let [r, g, b, a] = std::mem::take(sum);
                    if stride == 3 {
                        rgba.extend_from_slice(&[r, g, b].map(|v| ((v + area / 2) / area) as u8));
                        rgba.push(255);
                    } else {
                        rgba.extend_from_slice(&average(
                            [r, g, b].map(u64::from),
                            u64::from(a),
                            u64::from(area),
                        ));
                    }
                }
            }
        }
        Ok(Some(RgbaImage::try_new(width, height, rgba)?))
    }
}

fn average(rgb: [u64; 3], alpha: u64, area: u64) -> [u8; 4] {
    let a = ((alpha + area / 2) / area) as u8;
    if a == 0 {
        return [0; 4];
    }
    let [r, g, b] = rgb.map(|c| ((c + alpha / 2) / alpha) as u8);
    [r, g, b, a]
}

/// Area weights in integer units of 1 / output dimension. Split edge
/// samples proportionally even when an odd input does not divide evenly.
/// Accumulate premultiplied components and return straight-alpha RGBA.
pub(super) fn reduce(
    image: &RgbaImage,
    width: u32,
    height: u32,
) -> Result<RgbaImage, crate::RgbaImageError> {
    reduce_area(image, (width, height), (0, 0), (width, height))
}

fn reduce_window(image: &RgbaImage, r: RasterRegion) -> Result<RgbaImage, crate::RgbaImageError> {
    reduce_area(
        image,
        (image.width / r.divisor, image.height / r.divisor),
        (r.x, r.y),
        (r.width, r.height),
    )
}

fn reduce_area(
    image: &RgbaImage,
    level: (u32, u32),
    (x0, y0): (u32, u32),
    (width, height): (u32, u32),
) -> Result<RgbaImage, crate::RgbaImageError> {
    let mut rgba = Vec::with_capacity(crate::rgba::checked_rgba_len(width, height)?);
    let (sw, sh) = (u64::from(image.width), u64::from(image.height));
    let (dw, dh) = (u64::from(level.0), u64::from(level.1));
    let aligned = sw.is_multiple_of(dw) && sh.is_multiple_of(dh);
    let area = if aligned {
        (sw / dw) * (sh / dh)
    } else {
        sw * sh
    };
    let pixels = image.rgba.as_chunks::<4>().0;
    for y in u64::from(y0)..u64::from(y0 + height) {
        let (top, bottom) = (y * sh, (y + 1) * sh);
        for x in u64::from(x0)..u64::from(x0 + width) {
            let (left, right) = (x * sw, (x + 1) * sw);
            let mut rgb = [0u64; 3];
            let mut alpha = 0u64;
            for sy in top / dh..bottom.div_ceil(dh) {
                let wy = if aligned {
                    1
                } else {
                    bottom.min((sy + 1) * dh) - top.max(sy * dh)
                };
                for sx in left / dw..right.div_ceil(dw) {
                    let wx = if aligned {
                        1
                    } else {
                        right.min((sx + 1) * dw) - left.max(sx * dw)
                    };
                    let [r, g, b, a] = pixels[(sy * sw + sx) as usize];
                    let weight = u64::from(a) * wx * wy;
                    alpha += weight;
                    rgb[0] += weight * u64::from(r);
                    rgb[1] += weight * u64::from(g);
                    rgb[2] += weight * u64::from(b);
                }
            }
            rgba.extend_from_slice(&average(rgb, alpha, area));
        }
    }
    RgbaImage::try_new(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{encode_jpeg, encode_png, probe_raster_image};

    #[test]
    fn level_rounds_up_and_native_jpeg_scaling_precedes_any_box_filter() {
        let image = RgbaImage::try_new(257, 129, [25, 55, 120, 255].repeat(257 * 129)).unwrap();
        let bytes = encode_jpeg(&image, 90).unwrap().bytes;
        let source = probe_raster_image(&bytes).unwrap();
        for (scale, size) in [
            (0.51, (257, 129)),
            (0.5, (129, 65)),
            (0.25, (65, 33)),
            (0.125, (33, 17)),
            (0.0625, (17, 9)),
            (0.0001, (1, 1)),
        ] {
            let plan = RasterDecodePlan::new(source, scale);
            assert_eq!(plan.dimensions(), size);
            let result = plan.decode(&bytes).unwrap();
            assert_eq!((result.width, result.height), size);
            assert!(
                result
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[2].abs_diff(120) < 4 && p[3] == 255)
            );
        }
        let plan = RasterDecodePlan::new(source, 0.0625);
        assert_eq!(plan.peak_rgba_bytes(), (33 * 17 + 17 * 9) * 4);
        assert_eq!(
            plan.full_decode_fallback().unwrap().peak_rgba_bytes(),
            (257 * 129 + 17 * 9) * 4
        );
        let wrong = RasterImageMetadata {
            width: 258,
            ..source
        };
        assert!(RasterDecodePlan::new(wrong, 0.125).decode(&bytes).is_err());
    }

    #[test]
    fn png_scanlines_match_full_frame_reduction_and_validate_the_stream() {
        for color in [png::ColorType::Rgb, png::ColorType::Rgba] {
            let pixels = (0..32 * 16 * color.samples())
                .map(|i| (i.wrapping_mul(47) ^ i.wrapping_shr(2)) as u8)
                .collect::<Vec<_>>();
            let mut encoded = Vec::new();
            let mut encoder = png::Encoder::new(&mut encoded, 32, 16);
            encoder.set_color(color);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
            let metadata = probe_raster_image(&encoded).unwrap();
            let full = crate::decode_png(&encoded).unwrap();
            let region = RasterRegion {
                divisor: 1,
                x: 5,
                y: 1,
                width: 7,
                height: 3,
            };
            let crop = RasterDecodePlan::for_region(metadata, region).unwrap();
            let rows = full.rgba.as_chunks::<{ 32 * 4 }>().0.iter().skip(1).take(3);
            let original = RgbaImage::try_new(
                7,
                3,
                rows.flat_map(|r| r[5 * 4..12 * 4].iter().copied())
                    .collect(),
            )
            .unwrap();
            assert_eq!(
                crop.full_decode_fallback().unwrap().peak_rgba_bytes(),
                full.rgba.len()
            );
            assert_eq!(crop.peak_rgba_bytes(), 7 * 3 * 4);
            assert_eq!(crop.decode_once(&encoded).unwrap().unwrap(), original);
            assert_eq!(
                crop.full_decode_fallback()
                    .unwrap()
                    .decode(&encoded)
                    .unwrap(),
                original
            );
            assert!(
                RasterDecodePlan::for_region(
                    metadata,
                    RasterRegion {
                        x: u32::MAX,
                        ..region
                    }
                )
                .is_none()
            );
            for level in [2, 4, 8, 16] {
                let plan = RasterDecodePlan::new(metadata, 1. / f64::from(level));
                let thumbnail = plan.decode_once(&encoded).unwrap().unwrap();
                assert_eq!(
                    plan.peak_rgba_bytes(),
                    thumbnail.rgba.len() + thumbnail.width as usize * 16
                );
                assert_eq!(thumbnail, reduce(&full, 32 / level, 16 / level).unwrap());
                assert_eq!(plan.reduce_original(&full).unwrap(), thumbnail);
            }
            let reduced_region = RasterRegion {
                divisor: 2,
                ..region
            };
            let plan = RasterDecodePlan::for_region(metadata, reduced_region).unwrap();
            let level = reduce(&full, 16, 8).unwrap();
            let expected = RgbaImage::try_new(
                7,
                3,
                level.rgba.as_chunks::<64>().0[1..4]
                    .iter()
                    .flat_map(|row| row[5 * 4..12 * 4].iter().copied())
                    .collect(),
            )
            .unwrap();
            assert_eq!(plan.peak_rgba_bytes(), 7 * 3 * 4 + 7 * 16);
            assert_eq!(plan.decode_once(&encoded).unwrap().unwrap(), expected);
            assert_eq!(plan.reduce_original(&full).unwrap(), expected);
            let retry = plan.full_decode_fallback().unwrap();
            assert_eq!(
                retry.peak_rgba_bytes(),
                full.rgba.len() + expected.rgba.len()
            );
            assert_eq!(retry.decode(&encoded).unwrap(), expected);
            for divisor in [0, 3, 4, u32::MAX] {
                assert!(
                    RasterDecodePlan::for_region(metadata, RasterRegion { divisor, ..region })
                        .is_none()
                );
            }
            let start = encoded.windows(4).position(|w| w == b"IDAT").unwrap();
            let length = u32::from_be_bytes(encoded[start - 4..start].try_into().unwrap()) as usize;
            encoded.truncate(start + 4 + length / 2);
            assert!(crop.decode_once(&encoded).is_err());
            assert!(plan.decode_once(&encoded).is_err());
            assert!(
                RasterDecodePlan::new(metadata, 0.25)
                    .decode(&encoded)
                    .is_err()
            );
        }
    }

    #[test]
    fn opaque_white_at_largest_scanline_block_preserves_all_components() {
        let image = RgbaImage::try_new(256, 256, vec![255; 256 * 256 * 4]).unwrap();
        let bytes = encode_png(&image).unwrap().bytes;
        let metadata = probe_raster_image(&bytes).unwrap();
        let plan = RasterDecodePlan::new(metadata, 1. / 256.);
        assert_eq!(plan.decode(&bytes).unwrap().rgba, [255; 4]);
    }

    #[test]
    fn gif_and_bmp_reduce_the_decoded_first_frame() {
        let pixels = image::RgbaImage::from_fn(4, 4, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            image::Rgba([v, v, v, 255])
        });
        for format in [image::ImageFormat::Gif, image::ImageFormat::Bmp] {
            let mut output = std::io::Cursor::new(Vec::new());
            pixels.write_to(&mut output, format).unwrap();
            let bytes = output.into_inner();
            let plan = RasterDecodePlan::new(probe_raster_image(&bytes).unwrap(), 0.5);
            let image = plan.decode(&bytes).unwrap();
            assert_eq!(image.rgba, [128, 128, 128, 255].repeat(4), "{format:?}");
        }
    }

    #[test]
    fn transparent_rgb_does_not_bleed_and_partial_pixels_keep_their_weight() {
        let image =
            RgbaImage::try_new(3, 1, vec![255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 255]).unwrap();
        let bytes = encode_png(&image).unwrap().bytes;
        let source = probe_raster_image(&bytes).unwrap();
        let plan = RasterDecodePlan::new(source, 0.5);
        assert_eq!(plan.peak_rgba_bytes(), 20);
        assert_eq!(
            plan.decode(&bytes).unwrap().rgba,
            [255, 0, 0, 170, 0, 0, 255, 170]
        );
        for scale in [1., 2., 0., f64::NAN, f64::INFINITY] {
            assert_eq!(
                RasterDecodePlan::new(source, scale).decode(&bytes).unwrap(),
                image
            );
        }
    }
}
