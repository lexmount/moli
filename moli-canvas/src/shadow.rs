//! Drop shadows on premultiplied RGBA surfaces.

use crate::CompositeOperation;

/// Paint an offset shadow behind the source. The mask contains the blurred
/// source alpha in row-major order. The supplied color is straight RGBA.
pub fn composite_drop_shadow(
    pixels: &mut [[f32; 4]],
    width: usize,
    alpha: &[f32],
    offset: [f64; 2],
    color: [f32; 4],
) -> Option<()> {
    if pixels.len() != alpha.len()
        || width == 0
        || !pixels.len().is_multiple_of(width)
        || !offset.iter().all(|value| value.is_finite())
    {
        return None;
    }
    let height = pixels.len() / width;
    let sample = |x: isize, y: isize| {
        if (x as usize) >= width || (y as usize) >= height {
            return 0.0;
        }
        alpha[y as usize * width + x as usize]
    };
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let x = (i % width) as f64 - offset[0];
        let y = (i / width) as f64 - offset[1];
        if x <= -1.0 || y <= -1.0 || x >= width as f64 || y >= height as f64 {
            continue;
        }
        let (ix, iy) = (x.floor() as isize, y.floor() as isize);
        let (tx, ty) = ((x - x.floor()) as f32, (y - y.floor()) as f32);
        let row = |j| sample(ix, j) * (1.0 - tx) + sample(ix + 1, j) * tx;
        let [r, g, b, a] = color;
        let a = a * (row(iy) * (1.0 - ty) + row(iy + 1) * ty);
        *pixel = CompositeOperation::SourceOver.apply([r * a, g * a, b * a, a], *pixel);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractional_drop_shadow_offsets_mix_only_the_in_bounds_mask() {
        let mut pixels = [[0.0; 4]; 4];
        pixels[0] = [1.0, 0.0, 0.0, 1.0];
        composite_drop_shadow(
            &mut pixels,
            2,
            &[1.0, 0.0, 0.0, 0.0],
            [0.5, 0.5],
            [0.0, 0.0, 1.0, 0.5],
        )
        .unwrap();
        assert_eq!(pixels[0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(pixels[1..], [[0.0, 0.0, 0.125, 0.125]; 3]);
    }

    #[test]
    fn negative_drop_shadow_offsets_clip_at_the_edges_and_reject_invalid_geometry() {
        let mut pixels = [[0.0; 4]; 2];
        let color = [0.0, 1.0, 0.0, 1.0];
        composite_drop_shadow(&mut pixels, 2, &[0.0, 1.0], [-1.0, 0.0], color).unwrap();
        assert_eq!(pixels, [color, [0.0; 4]]);
        assert!(composite_drop_shadow(&mut pixels, 2, &[1.0], [0.0; 2], color).is_none());
        assert!(composite_drop_shadow(&mut pixels, 2, &[1.0; 2], [f64::NAN, 0.0], color).is_none());
        composite_drop_shadow(&mut pixels, 2, &[1.0; 2], [-f64::MAX, 0.0], color).unwrap();
        assert_eq!(pixels, [color, [0.0; 4]]);
    }
}
