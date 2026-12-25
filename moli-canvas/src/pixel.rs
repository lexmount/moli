use crate::types::{DrawImageBlit, Rgba8Rect, ScaleFilter, byte_len, surface_matches_len};

#[inline]
pub fn multiply_u8_color(a: u8, b: u8) -> u8 {
    let c = a as u32 * b as u32 + 128;
    ((c + (c >> 8)) >> 8) as u8
}

pub fn premultiply_rgba8_in_place(pixels: &mut [u8]) -> Option<bool> {
    if !pixels.len().is_multiple_of(4) {
        return None;
    }
    let mut opaque = true;
    for rgba in pixels.chunks_mut(4) {
        rgba[0] = multiply_u8_color(rgba[0], rgba[3]);
        rgba[1] = multiply_u8_color(rgba[1], rgba[3]);
        rgba[2] = multiply_u8_color(rgba[2], rgba[3]);
        opaque &= rgba[3] == u8::MAX;
    }
    Some(opaque)
}

pub fn flip_y_rgba8_in_place(pixels: &mut [u8], width: u32, height: u32) -> Option<()> {
    if !surface_matches_len(pixels, width, height) {
        return None;
    }
    let row_len = width as usize * 4;
    let half_height = height as usize / 2;
    let (top_half, bottom_half) = pixels.split_at_mut(pixels.len() - row_len * half_height);
    for row in 0..half_height {
        let top = &mut top_half[row * row_len..][..row_len];
        let bottom = &mut bottom_half[(half_height - row - 1) * row_len..][..row_len];
        top.swap_with_slice(bottom);
    }
    Some(())
}

pub fn copy_rgba8_rect(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    source_rect: Rgba8Rect,
    dest: &mut [u8],
    dest_width: u32,
    dest_height: u32,
    dest_x: u32,
    dest_y: u32,
) -> Option<()> {
    if !surface_matches_len(source, source_width, source_height)
        || !surface_matches_len(dest, dest_width, dest_height)
        || !source_rect.fits_within(source_width, source_height)
        || !(Rgba8Rect {
            x: dest_x,
            y: dest_y,
            width: source_rect.width,
            height: source_rect.height,
        })
        .fits_within(dest_width, dest_height)
    {
        return None;
    }

    if source_width == dest_width
        && source_height == dest_height
        && source_rect.x == dest_x
        && source_rect.y == dest_y
        && source_rect.width == source_width
        && source_rect.height == source_height
    {
        dest.copy_from_slice(source);
        return Some(());
    }

    let source_row_len = source_width as usize * 4;
    let dest_row_len = dest_width as usize * 4;
    let source_col_offset = source_rect.x as usize * 4;
    let dest_col_offset = dest_x as usize * 4;
    let row_copy_len = source_rect.width as usize * 4;
    let source_first_row = source_rect.y as usize * source_row_len;
    let dest_first_row = dest_y as usize * dest_row_len;

    for row in 0..source_rect.height as usize {
        let source_start = source_first_row + row * source_row_len + source_col_offset;
        let dest_start = dest_first_row + row * dest_row_len + dest_col_offset;
        dest[dest_start..dest_start + row_copy_len]
            .copy_from_slice(&source[source_start..source_start + row_copy_len]);
    }
    Some(())
}

/// Composites one row of straight-alpha RGBA8 pixels using source-over.
pub fn composite_rgba8_over(destination: &mut [u8], source: &[u8]) {
    // Thin paths leave runs of transparent pixels. Blits often have
    // runs of opaque pixels. Both cases can avoid reading the destination.
    let n = destination.len().min(source.len()) / 4;
    let (dst, dst_tail) = destination.as_chunks_mut::<4>().0[..n].as_chunks_mut::<8>();
    let (src, src_tail) = source.as_chunks::<4>().0[..n].as_chunks::<8>();
    for (dst, src) in dst.iter_mut().zip(src) {
        let (any, all) = src.iter().fold((0, u32::MAX), |(any, all), pixel| {
            let rgba = u32::from_le_bytes(*pixel);
            (any | rgba, all & rgba)
        });
        if any >> 24 == 0 {
            continue;
        }
        if all >> 24 == 255 {
            *dst = *src;
            continue;
        }
        for (dst, src) in dst.iter_mut().zip(src) {
            composite_pixel_over(dst, src);
        }
    }
    for (dst, src) in dst_tail.iter_mut().zip(src_tail) {
        composite_pixel_over(dst, src);
    }
}

#[inline]
pub(crate) fn composite_pixel_over(dst: &mut [u8; 4], src: &[u8; 4]) {
    if src[3] == 0 {
        return;
    }
    if src[3] == 255 || dst[3] == 0 {
        dst.copy_from_slice(src);
        return;
    }
    if dst[3] == 255 {
        // The output is opaque. Cancel the common factor of 255 from
        // both weights so the channel divisor is constant.
        let a = u32::from(src[3]);
        for channel in 0..3 {
            let color = u32::from(src[channel]) * a + u32::from(dst[channel]) * (255 - a);
            dst[channel] = ((color + 127) / 255) as u8;
        }
        return;
    }

    let source_weight = u32::from(src[3]) * 255;
    let dest_weight = u32::from(dst[3]) * (255 - u32::from(src[3]));
    let alpha = source_weight + dest_weight;
    for channel in 0..3 {
        let color = u32::from(src[channel]) * source_weight + u32::from(dst[channel]) * dest_weight;
        dst[channel] = ((color + alpha / 2) / alpha) as u8;
    }
    dst[3] = ((alpha + 127) / 255) as u8;
}

#[allow(clippy::too_many_arguments)]
pub fn scale_rgba8_nearest(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
    target_left: i32,
    target_top: i32,
    target_width: u32,
    target_height: u32,
) -> Option<Vec<u8>> {
    scale_rgba8_with_sampler(
        source,
        source_width,
        source_height,
        blit,
        target_left,
        target_top,
        target_width,
        target_height,
        |x, y| {
            rgba8_pixel(
                source,
                source_width,
                nearest_texel(x, source_width),
                nearest_texel(y, source_height),
            )
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub fn scale_rgba8(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
    target_left: i32,
    target_top: i32,
    target_width: u32,
    target_height: u32,
    filter: ScaleFilter,
) -> Option<Vec<u8>> {
    match filter {
        ScaleFilter::Nearest => scale_rgba8_nearest(
            source,
            source_width,
            source_height,
            blit,
            target_left,
            target_top,
            target_width,
            target_height,
        ),
        ScaleFilter::Bilinear => scale_rgba8_bilinear(
            source,
            source_width,
            source_height,
            blit,
            target_left,
            target_top,
            target_width,
            target_height,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn scale_rgba8_bilinear(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
    target_left: i32,
    target_top: i32,
    target_width: u32,
    target_height: u32,
) -> Option<Vec<u8>> {
    scale_rgba8_with_sampler(
        source,
        source_width,
        source_height,
        blit,
        target_left,
        target_top,
        target_width,
        target_height,
        |x, y| {
            // Texel centers are half-integers in the source image.
            sample_rgba8_bilinear(
                source,
                source_width,
                source_height,
                (x - 0.5).clamp(0.0, f64::from(source_width - 1)),
                (y - 0.5).clamp(0.0, f64::from(source_height - 1)),
            )
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn scale_rgba8_with_sampler(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
    target_left: i32,
    target_top: i32,
    target_width: u32,
    target_height: u32,
    mut sample: impl FnMut(f64, f64) -> [u8; 4],
) -> Option<Vec<u8>> {
    if !surface_matches_len(source, source_width, source_height) {
        return None;
    }
    let mut scaled = vec![0; byte_len(target_width, target_height)?];
    let scale_x = blit.source_width / blit.dest_width;
    let scale_y = blit.source_height / blit.dest_height;
    for target_y in 0..target_height {
        let dest_y = target_top + target_y as i32;
        let local_y = dest_y as f64 + 0.5 - blit.dest_y;
        let src_y = blit.source_y + local_y * scale_y;
        if !(0.0..f64::from(source_height)).contains(&src_y) {
            continue;
        }
        for target_x in 0..target_width {
            let dest_x = target_left + target_x as i32;
            let local_x = dest_x as f64 + 0.5 - blit.dest_x;
            let src_x = blit.source_x + local_x * scale_x;
            if !(0.0..f64::from(source_width)).contains(&src_x) {
                continue;
            }
            let rgba = sample(src_x, src_y);
            let target_index = ((target_y * target_width + target_x) * 4) as usize;
            scaled[target_index..target_index + 4].copy_from_slice(&rgba);
        }
    }
    Some(scaled)
}

fn sample_rgba8_bilinear(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    x: f64,
    y: f64,
) -> [u8; 4] {
    let x0 = x.floor().max(0.0).min((source_width - 1) as f64) as u32;
    let y0 = y.floor().max(0.0).min((source_height - 1) as f64) as u32;
    let x1 = x0.saturating_add(1).min(source_width - 1);
    let y1 = y0.saturating_add(1).min(source_height - 1);
    let fx = (x - x0 as f64).clamp(0.0, 1.0);
    let fy = (y - y0 as f64).clamp(0.0, 1.0);
    let top_left = rgba8_pixel(source, source_width, x0, y0);
    let top_right = rgba8_pixel(source, source_width, x1, y0);
    let bottom_left = rgba8_pixel(source, source_width, x0, y1);
    let bottom_right = rgba8_pixel(source, source_width, x1, y1);
    let pixels = [top_left, top_right, bottom_left, bottom_right];
    let interpolate = |[a, b, c, d]: [f64; 4]| lerp(lerp(a, b, fx), lerp(c, d, fx), fy);
    let alpha = interpolate(pixels.map(|pixel| f64::from(pixel[3])));
    if alpha == 0.0 {
        return [0; 4];
    }
    let mut out = [0; 4];
    for (index, channel) in out[..3].iter_mut().enumerate() {
        let weighted =
            interpolate(pixels.map(|pixel| f64::from(pixel[index]) * f64::from(pixel[3])));
        *channel = (weighted / alpha).round() as u8;
    }
    out[3] = alpha.round() as u8;
    out
}

fn rgba8_pixel(source: &[u8], source_width: u32, x: u32, y: u32) -> [u8; 4] {
    let index = ((y * source_width + x) * 4) as usize;
    [
        source[index],
        source[index + 1],
        source[index + 2],
        source[index + 3],
    ]
}

fn lerp(start: f64, end: f64, amount: f64) -> f64 {
    start + (end - start) * amount
}

fn nearest_texel(coordinate: f64, length: u32) -> u32 {
    // At a tie between texel centers, Canvas selects the lower texel.
    (coordinate.ceil() - 1.0).clamp(0.0, f64::from(length - 1)) as u32
}

#[test]
fn source_over_matches_scalar_weights_for_blocks_and_tails() {
    for a in 0..=255u8 {
        let mut source = [[31, 23, 191, a]; 27];
        source[..8].fill([7, 13, 29, 0]);
        source[8..16].fill([25, 27, 209, 255]);
        source[16][3] = 0;
        source[23][3] = 255;
        let mut actual = [[237, 61, 7, 255]; 29];
        actual[1][3] = 0;
        actual[18][3] = 81;
        actual[25][3] = 0;
        let mut expected = actual;
        for (dst, src) in expected.iter_mut().zip(source) {
            if src[3] == 0 {
                continue;
            }
            let s = u32::from(src[3]) * 255;
            let d = u32::from(dst[3]) * (255 - u32::from(src[3]));
            for i in 0..3 {
                let color = u32::from(src[i]) * s + u32::from(dst[i]) * d;
                dst[i] = ((color + (s + d) / 2) / (s + d)) as u8;
            }
            dst[3] = ((s + d + 127) / 255) as u8;
        }
        composite_rgba8_over(actual.as_flattened_mut(), source.as_flattened());
        assert_eq!(actual, expected, "source alpha {a}");
    }
}

#[cfg(test)]
mod resampling_tests {
    use super::*;

    #[test]
    fn bilinear_sampling_excludes_hidden_colors_and_weights_partial_alpha() {
        let hidden = [255, 0, 0, 0, 0, 0, 255, 255];
        assert_eq!(
            sample_rgba8_bilinear(&hidden, 2, 1, 0.5, 0.0),
            [0, 0, 255, 128]
        );
        assert_eq!(
            sample_rgba8_bilinear(&hidden, 1, 2, 0.0, 0.5),
            [0, 0, 255, 128]
        );
        let partial = [255, 0, 0, 64, 0, 0, 255, 192];
        assert_eq!(
            sample_rgba8_bilinear(&partial, 2, 1, 0.5, 0.0),
            [64, 0, 191, 128]
        );
        let clear = [100, 200, 50, 0, 50, 100, 150, 0];
        assert_eq!(sample_rgba8_bilinear(&clear, 2, 1, 0.5, 0.0), [0; 4]);
    }

    fn grey(values: &[u8]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| [*value, *value, *value, 255])
            .collect()
    }

    #[test]
    fn canvas_resampling_uses_destination_pixel_centers_on_both_axes() {
        let source = grey(&[0, 80, 160]);
        for (width, height) in [(3, 1), (1, 3)] {
            let (target_width, target_height) = if width == 3 { (2, 1) } else { (1, 2) };
            let blit = DrawImageBlit::new(
                0.0,
                0.0,
                f64::from(width),
                f64::from(height),
                0.0,
                0.0,
                f64::from(target_width),
                f64::from(target_height),
            )
            .unwrap();
            for (filter, expected) in [
                (ScaleFilter::Nearest, grey(&[0, 160])),
                (ScaleFilter::Bilinear, grey(&[20, 140])),
            ] {
                assert_eq!(
                    scale_rgba8(
                        &source,
                        width,
                        height,
                        blit,
                        0,
                        0,
                        target_width,
                        target_height,
                        filter
                    )
                    .unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn canvas_resampling_preserves_identity_and_clamps_upscaled_edges() {
        let source = grey(&[0, 80]);
        for filter in [ScaleFilter::Nearest, ScaleFilter::Bilinear] {
            let identity = DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 2.0, 1.0).unwrap();
            assert_eq!(
                scale_rgba8(&source, 2, 1, identity, 0, 0, 2, 1, filter).unwrap(),
                source
            );
        }
        let upscale = DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 4.0, 1.0).unwrap();
        assert_eq!(
            scale_rgba8(&source, 2, 1, upscale, 0, 0, 4, 1, ScaleFilter::Bilinear).unwrap(),
            grey(&[0, 20, 60, 80])
        );
    }

    #[test]
    fn canvas_resampling_accounts_for_crop_and_destination_offsets() {
        let source = grey(&[0, 80, 160, 240]);
        let blit = DrawImageBlit::new(1.0, 0.0, 3.0, 1.0, 4.0, 3.0, 2.0, 1.0).unwrap();
        assert_eq!(
            scale_rgba8(&source, 4, 1, blit, 4, 3, 2, 1, ScaleFilter::Nearest).unwrap(),
            grey(&[80, 240])
        );
        assert_eq!(
            scale_rgba8(&source, 4, 1, blit, 4, 3, 2, 1, ScaleFilter::Bilinear).unwrap(),
            grey(&[100, 220])
        );
        // An exact source-image edge still samples its first texel. The
        // nearest tie rule must not turn that inclusive edge transparent.
        let offset = DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 0.5, 0.5, 1.0, 1.0).unwrap();
        for filter in [ScaleFilter::Nearest, ScaleFilter::Bilinear] {
            assert_eq!(
                scale_rgba8(&grey(&[80]), 1, 1, offset, 0, 0, 1, 1, filter).unwrap(),
                grey(&[80])
            );
        }
        let invalid_source = &source[..source.len() - 1];
        assert!(
            scale_rgba8(invalid_source, 4, 1, blit, 4, 3, 2, 1, ScaleFilter::Nearest).is_none()
        );
    }
}
