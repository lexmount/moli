//! Power-of-two whole-image reductions. Source coordinates and intrinsic
//! dimensions stay in original pixels throughout layout.

use crate::{
    RasterDecodeError, RasterImageFormat, RasterImageMetadata, RgbaImage,
    decode_raster_image_with_metadata, jpeg,
};

/// An output size and the largest RGBA allocation needed while producing it.
/// Construct this from the metadata probed on the same immutable input.
#[derive(Clone, Copy, Debug)]
pub struct RasterDecodePlan {
    source: RasterImageMetadata,
    output: (u32, u32),
    jpeg_divisor: u32,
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
        Self {
            source,
            output,
            jpeg_divisor: if source.format == RasterImageFormat::Jpeg {
                divisor.min(8)
            } else {
                1
            },
        }
    }

    pub fn dimensions(self) -> (u32, u32) {
        self.output
    }

    fn intermediate(self) -> (u32, u32) {
        (
            self.source.width.div_ceil(self.jpeg_divisor),
            self.source.height.div_ceil(self.jpeg_divisor),
        )
    }

    /// The output and the intermediate coexist until the box filter finishes.
    /// Reserve for the full fallback when eligibility for native scaling
    /// depends on stream features unavailable in the dimension probe.
    pub fn peak_rgba_bytes(self) -> usize {
        let (w, h) = self.intermediate();
        let bytes = |(w, h)| crate::rgba::checked_rgba_len(w, h).unwrap_or(usize::MAX);
        let working = bytes((w, h));
        if (w, h) == self.output {
            working
        } else {
            working.saturating_add(bytes(self.output))
        }
    }

    /// Some JPEG codings do not support reduced IDCT. A caller that wants to
    /// retry must first budget the larger intermediate.
    pub fn full_decode_fallback(self) -> Option<Self> {
        (self.jpeg_divisor > 1).then_some(Self {
            jpeg_divisor: 1,
            ..self
        })
    }

    pub fn decode(self, bytes: &[u8]) -> Result<RgbaImage, RasterDecodeError> {
        if self.output != (self.source.width, self.source.height) {
            if self.source.format == RasterImageFormat::WebP {
                return crate::webp::decode(bytes, self.source, self.output);
            }
            if self.source.format == RasterImageFormat::Png
                && let Some(thumbnail) = self.png_thumbnail(bytes)?
            {
                return Ok(thumbnail);
            }
        }
        let image = if self.jpeg_divisor == 1 {
            decode_raster_image_with_metadata(bytes, self.source)?.image
        } else {
            crate::raster::check_encoded_budget(bytes)?;
            jpeg::decode_scaled(
                bytes,
                Some((self.source.width, self.source.height)),
                self.jpeg_divisor,
            )?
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
            return Ok(image);
        }
        Ok(reduce(&image, self.output.0, self.output.1)?)
    }

    // For complete, uniform blocks, consume each decoded scanline just once.
    // The full-image reservation remains sufficient if we need the generic
    // path for an interlaced PNG, animated subframe or fractional boundary.
    fn png_thumbnail(self, bytes: &[u8]) -> Result<Option<RgbaImage>, RasterDecodeError> {
        let (width, height) = self.output;
        let (sw, sh) = (self.source.width, self.source.height);
        if width == 0 || height == 0 || !sw.is_multiple_of(width) || !sh.is_multiple_of(height) {
            return Ok(None);
        }
        let block = sw / width;
        // A 256 x 256 block of opaque white fits in four u32 sums.
        if !(2..=256).contains(&block) || sh / height != block {
            return Ok(None);
        }
        crate::raster::check_encoded_budget(bytes)?;
        let mut reader = crate::png::read_png(bytes)?;
        let info = reader.info();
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
        let mut sums = vec![[0u32; 4]; width as usize];
        let mut rgba = Vec::with_capacity(crate::rgba::checked_rgba_len(width, height)?);
        let mut rows = 0;
        // Read through the end of IDAT, including errors after the last row.
        while let Some(row) = reader.next_row().map_err(crate::PngDecodeError::from)? {
            for (sum, chunk) in sums
                .iter_mut()
                .zip(row.data().chunks_exact(block as usize * stride))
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
            rows += 1;
            if rows == block {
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
                rows = 0;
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
    let mut rgba = Vec::with_capacity(crate::rgba::checked_rgba_len(width, height)?);
    let (sw, sh) = (u64::from(image.width), u64::from(image.height));
    let (dw, dh) = (u64::from(width), u64::from(height));
    let aligned = sw.is_multiple_of(dw) && sh.is_multiple_of(dh);
    let area = if aligned {
        (sw / dw) * (sh / dh)
    } else {
        sw * sh
    };
    let pixels = image.rgba.as_chunks::<4>().0;
    for y in 0..dh {
        let (top, bottom) = (y * sh, (y + 1) * sh);
        for x in 0..dw {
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
            for level in [2, 4, 8, 16] {
                let plan = RasterDecodePlan::new(metadata, 1. / f64::from(level));
                let thumbnail = plan.png_thumbnail(&encoded).unwrap().unwrap();
                assert_eq!(thumbnail, reduce(&full, 32 / level, 16 / level).unwrap());
            }
            let start = encoded.windows(4).position(|w| w == b"IDAT").unwrap();
            let length = u32::from_be_bytes(encoded[start - 4..start].try_into().unwrap()) as usize;
            encoded.truncate(start + 4 + length / 2);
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
