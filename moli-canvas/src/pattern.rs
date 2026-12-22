//! Sample a pattern and composite it directly into a Canvas 2D scanline.

#[cfg(test)]
use std::sync::Arc;

use crate::{
    CompositeOperation,
    pixel::{composite_pixel_over, multiply_u8_color},
    types::surface_matches_len,
};
#[cfg(test)]
use moli_image::RgbaImage;

#[derive(Clone, Copy, strum::EnumString)]
#[strum(serialize_all = "kebab-case")]
pub enum PatternRepetition {
    #[strum(serialize = "", serialize = "repeat")]
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}

impl PatternRepetition {
    pub fn repeats_x(self) -> bool {
        matches!(self, Self::Repeat | Self::RepeatX)
    }

    pub fn repeats_y(self) -> bool {
        matches!(self, Self::Repeat | Self::RepeatY)
    }
}

/// A pattern retains its source snapshot and repetition mode across draws.
#[derive(Clone)]
pub struct PatternTile {
    image: moli_image::PixelLease,
    repeat_x: bool,
    repeat_y: bool,
}

impl PatternTile {
    pub fn new(image: moli_image::PixelLease, repetition: PatternRepetition) -> Option<Self> {
        if image.rgba.is_empty() || !surface_matches_len(&image.rgba, image.width, image.height) {
            return None;
        }
        Some(Self {
            image,
            repeat_x: repetition.repeats_x(),
            repeat_y: repetition.repeats_y(),
        })
    }

    /// Freeze the mapping from canvas pixels to tile coordinates for one draw.
    pub fn sampler(&self, inverse: [f64; 6]) -> PatternSampler {
        PatternSampler {
            tile: self.clone(),
            inverse,
        }
    }
}

pub struct PatternSampler {
    tile: PatternTile,
    inverse: [f64; 6],
}

impl PatternSampler {
    /// The caller supplies coverage (including global alpha) for each pixel.
    /// The coordinates are absolute, even when the shape raster was cropped.
    pub fn composite_row(
        &self,
        dst: &mut [[u8; 4]],
        x: u32,
        y: u32,
        operation: CompositeOperation,
        coverage: impl Fn(usize) -> u8,
    ) {
        let [a, b, c, d, e, f] = self.inverse;
        let x = f64::from(x) + 0.5;
        let y = f64::from(y) + 0.5;
        let width = self.tile.image.width;
        let height = self.tile.image.height;
        let pixels = self.tile.image.rgba.as_chunks::<4>().0;
        let paint = |pixel: &mut [u8; 4], mut source: [u8; 4], alpha| {
            source[3] = multiply_u8_color(source[3], alpha);
            if operation == CompositeOperation::SourceOver {
                composite_pixel_over(pixel, &source);
            } else {
                *pixel = operation.apply_rgba8(*pixel, source);
            }
        };

        // For an unscaled, repeating row, wrap once at the start and walk
        // contiguous texels. No per-pixel matrix multiply or floating modulo.
        if self.tile.repeat_x
            && a == 1.0
            && b == 0.0
            && let Some(u) = coordinate(x + c * y + e, width, true)
            && let Some(v) = coordinate(d * y + f, height, self.tile.repeat_y)
        {
            let start = v * width as usize;
            let row = &pixels[start..start + width as usize];
            let samples = row[u..].iter().chain(row.iter().cycle());
            for (i, (pixel, &source)) in dst.iter_mut().zip(samples).enumerate() {
                paint(pixel, source, coverage(i));
            }
            return;
        }

        for (i, pixel) in dst.iter_mut().enumerate() {
            let alpha = coverage(i);
            if alpha == 0 && !operation.affects_transparent_source() {
                continue;
            }
            let x = x + i as f64;
            let u = coordinate(a * x + c * y + e, width, self.tile.repeat_x);
            let v = coordinate(b * x + d * y + f, height, self.tile.repeat_y);
            let source = match (u, v) {
                (Some(u), Some(v)) => pixels[v * width as usize + u],
                _ => [0; 4],
            };
            paint(pixel, source, alpha);
        }
    }
}

fn coordinate(value: f64, size: u32, repeat: bool) -> Option<usize> {
    if !repeat {
        return (0.0..f64::from(size))
            .contains(&value)
            .then_some(value as usize);
    }
    // Texel indices are integral. Avoid floating-point remainder for normal
    // draws, but do not saturate large, finite offsets to an i64 boundary.
    let index = value.floor();
    if index.abs() < i64::MAX as f64 {
        return Some((index as i64).rem_euclid(i64::from(size)) as usize);
    }
    index
        .is_finite()
        .then(|| index.rem_euclid(f64::from(size)) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(repetition: PatternRepetition) -> PatternTile {
        let image = RgbaImage::try_new(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
        PatternTile::new(Arc::new(image), repetition).unwrap()
    }

    #[test]
    fn pattern_repetition_axes_match_the_pixels_outside_the_first_tile() {
        for (keyword, x, y) in [
            ("", true, true),
            ("repeat", true, true),
            ("repeat-x", true, false),
            ("repeat-y", false, true),
            ("no-repeat", false, false),
        ] {
            let repetition = keyword.parse::<PatternRepetition>().unwrap();
            let sampler = tile(repetition).sampler([1., 0., 0., 1., 0., 0.]);
            for (column, row, covered) in [(2, 0, x), (0, 1, y), (2, 1, x && y)] {
                let mut pixel = [[0; 4]];
                sampler.composite_row(&mut pixel, column, row, CompositeOperation::Copy, |_| 255);
                assert_eq!(pixel[0][3] == 255, covered, "{keyword} ({column}, {row})");
            }
        }
    }

    #[test]
    fn repeated_coordinates_floor_before_wrapping_without_saturating() {
        assert_eq!(coordinate(-0.25, 3, true), Some(2));
        assert_eq!(coordinate(-0.25, 3, false), None);
        assert_eq!(coordinate(2.0_f64.powi(63), 3, true), Some(2));
        assert_eq!(coordinate(-2.0_f64.powi(64), 3, true), Some(2));
        assert_eq!(coordinate(f64::INFINITY, 3, true), None);
    }

    #[test]
    fn clipped_repeat_starts_at_the_canvas_phase_and_combines_alpha_once() {
        let sampler = tile(PatternRepetition::RepeatX).sampler([1.0, 0.0, 0.0, 1.0, -6.0, -4.0]);
        let mut row = [[0; 4]; 4];
        sampler.composite_row(&mut row, 3, 4, CompositeOperation::SourceOver, |i| {
            [255, 128, 128, 0][i]
        });
        assert_eq!(
            row,
            [[0, 0, 255, 128], [255, 0, 0, 128], [0, 0, 255, 64], [0; 4]]
        );
        sampler.composite_row(&mut row, 3, 5, CompositeOperation::Copy, |_| 255);
        assert_eq!(row, [[0; 4]; 4]);
    }

    #[test]
    fn rotated_nonrepeating_tile_composites_transparent_pixels_outside_its_bounds() {
        let sampler = tile(PatternRepetition::NoRepeat).sampler([0.0, -1.0, 1.0, 0.0, 0.0, 2.0]);
        let mut row = [[255; 4]; 3];
        sampler.composite_row(&mut row, 0, 1, CompositeOperation::Copy, |_| 255);
        assert_eq!(row, [[0; 4], [0, 0, 255, 128], [0; 4]]);
        let singular = tile(PatternRepetition::Repeat).sampler([f64::NAN; 6]);
        singular.composite_row(&mut row, 0, 1, CompositeOperation::Copy, |_| 255);
        assert_eq!(row, [[0; 4]; 3]);
    }
}
