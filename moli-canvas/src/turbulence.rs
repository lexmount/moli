//! Seeded, four-channel gradient noise for Canvas filters.
//! See https://www.w3.org/TR/filter-effects-1/#feTurbulenceElement.

/// Filter Effects noise parameters. Frequencies are cycles per pixel.
#[derive(Clone, Copy, Debug)]
pub struct Turbulence {
    pub frequency: [f64; 2],
    pub octaves: u32,
    pub seed: i64,
    pub stitch: bool,
    pub fractal: bool,
}

const SIZE: usize = 256;

struct Lattice {
    indices: [usize; SIZE],
    gradients: [[[f64; 2]; SIZE]; 4],
}

impl Lattice {
    fn new(seed: i64) -> Self {
        // Filter Effects specifies the generator, the order in which the
        // four channels consume its values, and the final index shuffle.
        const MODULUS: i64 = 2_147_483_647;
        let mut state = if seed <= 0 {
            1 - seed % (MODULUS - 1)
        } else {
            seed.min(MODULUS - 1)
        };
        let mut next = || {
            state = (state * 16807) % MODULUS;
            state as usize
        };
        let gradients = std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                loop {
                    let [x, y] =
                        std::array::from_fn(|_| (next() % (2 * SIZE)) as f64 - SIZE as f64);
                    let length = f64::hypot(x, y);
                    // Uniform points in the unit disk give unbiased directions.
                    if length > 0.0 && length <= SIZE as f64 {
                        break [x / length, y / length];
                    }
                }
            })
        });
        let mut indices = std::array::from_fn(|i| i);
        for i in (1..SIZE).rev() {
            indices.swap(i, next() % SIZE);
        }
        Self { indices, gradients }
    }

    fn sample(&self, point: [f64; 2], period: [f64; 2]) -> [f64; 4] {
        let lattice = point.map(f64::floor);
        let x = point[0] - lattice[0];
        let y = point[1] - lattice[1];
        let index = |axis: usize, delta: f64| {
            let value = lattice[axis] + delta;
            let value = if period[axis] > 0.0 {
                value.rem_euclid(period[axis])
            } else {
                value
            };
            value.rem_euclid(SIZE as f64) as usize % SIZE
        };
        let x0 = self.indices[index(0, 0.0)];
        let x1 = self.indices[index(0, 1.0)];
        let y0 = index(1, 0.0);
        let y1 = index(1, 1.0);
        let ease = |v: f64| v * v * (3.0 - 2.0 * v);
        let (sx, sy) = (ease(x), ease(y));
        std::array::from_fn(|channel| {
            let dot = |i: usize, j: usize, dx: f64, dy: f64| {
                let [gx, gy] = self.gradients[channel][self.indices[(i + j) % SIZE]];
                gx * dx + gy * dy
            };
            let row = |j, dy| {
                let left = dot(x0, j, x, dy);
                left + sx * (dot(x1, j, x - 1.0, dy) - left)
            };
            let top = row(y0, y);
            top + sy * (row(y1, y - 1.0) - top)
        })
    }
}

impl Turbulence {
    fn tile(&self, size: [u32; 2]) -> ([f64; 2], [f64; 2]) {
        let mut frequency = self.frequency;
        let mut period = [0.0; 2];
        if self.stitch {
            for axis in 0..2 {
                let length = f64::from(size[axis]);
                let count = frequency[axis] * length;
                if count > 0.0 {
                    let low = count.floor();
                    let high = count.ceil();
                    // Select the whole number of cycles with the smaller
                    // relative change in spatial frequency.
                    period[axis] = if count / low < high / count {
                        low
                    } else {
                        high
                    };
                    frequency[axis] = period[axis] / length;
                }
            }
        }
        (frequency, period)
    }

    fn pixel(&self, lattice: &Lattice, mut point: [f64; 2], mut period: [f64; 2]) -> [f32; 4] {
        let mut values = [0.0; 4];
        let mut strength = 1.0;
        // Beyond 32 octaves the remaining amplitude is smaller than the
        // precision of the supported output bitmaps.
        for _ in 0..self.octaves.min(32) {
            for (value, noise) in values.iter_mut().zip(lattice.sample(point, period)) {
                *value += strength * if self.fractal { noise } else { noise.abs() };
            }
            strength *= 0.5;
            point = point.map(|n| n * 2.0);
            period = period.map(|n| n * 2.0);
        }
        let color = values.map(|v| {
            let value = if self.fractal { (v + 1.0) * 0.5 } else { v };
            value.clamp(0.0, 1.0) as f32
        });
        let [r, g, b, a] = color;
        [r * a, g * a, b * a, a]
    }

    /// Fill a premultiplied RGBA surface, sampled at pixel centers.
    /// Invalid geometry or frequencies leave the destination untouched.
    pub fn render(&self, pixels: &mut [[f32; 4]], size: [u32; 2], origin: [f64; 2]) -> Option<()> {
        let [width, height] = size;
        if width == 0
            || height == 0
            || (width as usize).checked_mul(height as usize)? != pixels.len()
        {
            return None;
        }
        for axis in 0..2 {
            let f = self.frequency[axis];
            let edge = origin[axis].abs() + f64::from(size[axis]);
            if !f.is_finite()
                || f < 0.0
                || !edge.is_finite()
                || !(edge * f.max(1.0) * 2.0_f64.powi(32)).is_finite()
            {
                return None;
            }
        }
        if self.frequency == [0.0; 2] || self.octaves == 0 {
            pixels.fill(if self.fractal {
                [0.25, 0.25, 0.25, 0.5]
            } else {
                [0.0; 4]
            });
            return Some(());
        }
        let lattice = Lattice::new(self.seed);
        let (frequency, period) = self.tile(size);
        for (y, row) in pixels.chunks_exact_mut(width as usize).enumerate() {
            let y = (y as f64 + origin[1] + 0.5) * frequency[1];
            for (x, pixel) in row.iter_mut().enumerate() {
                let x = (x as f64 + origin[0] + 0.5) * frequency[0];
                *pixel = self.pixel(&lattice, [x, y], period);
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_turbulence_matches_filter_effects_reference_pixels() {
        // Filter Effects §feTurbulence, evaluated independently at two
        // lattice positions before quantizing the premultiplied channels.
        for (seed, point, octaves, fractal, expected) in [
            (
                42,
                [0.125, 0.875],
                3,
                true,
                [0.308_959_16, 0.276_395_02, 0.280_947_6, 0.512_851_6],
            ),
            (
                1,
                [0.5, 0.5],
                1,
                false,
                [0.163_554_56, 0.154_812, 0.172_802_93, 0.597_681_9],
            ),
        ] {
            let filter = Turbulence {
                frequency: [1.0; 2],
                octaves,
                seed,
                stitch: false,
                fractal,
            };
            let actual = filter.pixel(&Lattice::new(seed), point, [0.0; 2]);
            for (value, reference) in actual.into_iter().zip(expected) {
                assert!((value - reference).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn stitched_canvas_turbulence_repeats_at_the_bitmap_boundary() {
        let filter = Turbulence {
            frequency: [0.125, 0.175],
            octaves: 3,
            seed: -37,
            stitch: true,
            fractal: true,
        };
        let lattice = Lattice::new(filter.seed);
        let (frequency, period) = filter.tile([23, 19]);
        assert_eq!(period, [3.0, 3.0]);
        let origin = filter.pixel(&lattice, [0.25, 0.5], period);
        assert!(origin[3] > 0.0 && origin[3] < 1.0);
        assert_eq!(
            origin,
            filter.pixel(&lattice, [0.25 + frequency[0] * 23.0, 0.5], period)
        );
        assert_eq!(
            origin,
            filter.pixel(&lattice, [0.25, 0.5 - frequency[1] * 19.0], period)
        );
    }

    #[test]
    fn turbulence_validates_the_target_before_writing() {
        let mut filter = Turbulence {
            frequency: [0.0; 2],
            octaves: 1,
            seed: 1,
            stitch: false,
            fractal: true,
        };
        let mut pixels = [[1.0; 4]; 2];
        assert_eq!(filter.render(&mut pixels, [1, 1], [0.0; 2]), None);
        assert_eq!(filter.render(&mut pixels, [2, 1], [f64::NAN, 0.0]), None);
        assert_eq!(pixels, [[1.0; 4]; 2]);
        filter.render(&mut pixels, [2, 1], [0.0; 2]).unwrap();
        assert_eq!(pixels, [[0.25, 0.25, 0.25, 0.5]; 2]);
        filter.frequency = [1.0; 2];
        filter.fractal = false;
        filter.render(&mut pixels, [2, 1], [0.0; 2]).unwrap();
        assert!((pixels[0][3] - 0.597_681_9).abs() < 1e-6);
        for [r, g, b, a] in pixels {
            assert!([r, g, b].iter().all(|v| (0.0..=a).contains(v)));
        }
    }
}
